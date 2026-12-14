//! Verified guest-local Win64 `odbc32.dll` resource-backed diagnostic posting
//! exports replacing the remaining message-posting Wine 12 stub rows in
//! `db/wine12_exports.tsv`:
//!
//! - `PostODBCComponentError` (Wine 12 `odbc32.spec`: named-only `-`; retail
//!   Windows 10/11 x64 `odbc32.dll` `sha256: 21ae45c7309de6a03122a36afd4798c4274c738e1c9d3ab6671ef97ee1abb5d2`,
//!   ImageBase `0x180000000`, PDB `ODBC32.pdb` `DD7C4DAF006B486DBD09A82A52F6C3DF1`,
//!   retail ord `#93`, RVA `0x3b600`; MinGW `lib32/odbc32.def`
//!   `PostODBCComponentError@4`; imported by retail x64 `odbccr32.dll` at IAT
//!   `0x1800103f0` and `odbccu32.dll` at IAT `0x1800103f8`).
//! - `PostODBCError` (Wine 12 `odbc32.spec`: named-only `-`; same retail x64
//!   `odbc32.dll`, retail ord `#94`, RVA `0x3b670`; MinGW `lib32/odbc32.def`
//!   `PostODBCError@16`; imported by retail x64 `odbccr32.dll` at IAT
//!   `0x1800103e8` and `odbccu32.dll` at IAT `0x1800103f0`).
//!
//! # Verified retail x64 ABI & numeric semantics
//! - `PostODBCComponentError(const PostODBCComponentErrorParams *params) -> void`:
//!   reads the 40-byte (`0x28`) parameter block (`cbSize` `+0x00`, `hHandle`
//!   `+0x08`, `idComponent` `+0x10`, `wStateId` `+0x12`, `wMsgId` `+0x14`,
//!   `rowNumber` `+0x18`, `colNumber` `+0x20`), serializes on the handle's
//!   recursive lock (`EnterObjectCS`/`LeaveObjectCS` via `odbc157`), and invokes
//!   the `AddError` (`0x18003a64c`) diagnostic path.
//! - `PostODBCError(SQLUSMALLINT component_id, SQLHANDLE handle, SQLUSMALLINT state_id, SQLUSMALLINT msg_id) -> void`:
//!   populates a 40-byte stack `PostODBCComponentErrorParams` with `cbSize = 0x28`,
//!   `rowNumber = -2` (`SQL_ROW_NUMBER_UNKNOWN`), `colNumber = -2`
//!   (`SQL_COLUMN_NUMBER_UNKNOWN`), and delegates to `PostODBCComponentError`.
//! - `AddError` (`0x18003a64c`): sets `fNativeError = 0`; when `wMsgId == 0xFFFF`
//!   (`-1i16`), reuses `wStateId` as the effective message string ID; preserves
//!   `rowNumber` and `colNumber`.
//! - `InitializeDll` (`0x18000a883..0x18000a8e4`) & `RetrieveErrInfo`
//!   (`0x18003b6b8..0x18003b877`): locates `%SystemRoot%\System32\odbcint.dll`
//!   (`GetSystemDirectoryW` + `\odbcint.dll`) strictly as a data/resource file
//!   (retail passes `0x68` = `LOAD_LIBRARY_AS_IMAGE_RESOURCE |
//!   LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE | LOAD_WITH_ALTERED_SEARCH_PATH`, never
//!   executing code). Resolves:
//!   1. SQLSTATE from `RT_STRING` ID `(wStateId as i16 as i32) + version_offset`,
//!      where `version_offset` (`pEnv+0xb4`, `0x1800033c9..0x1800033f5`,
//!      `0x18000fa84..0x18000faec`, `0x180002f7f..0x180002fd9`, `0x18000aaa4`)
//!      is `+1` for `SQL_OV_ODBC2` (`2`) and `+2` for `SQL_OV_ODBC3` (`3`),
//!      `SQL_OV_ODBC3_80` (`380`), or an unconfigured newly allocated `ENV` (`0`).
//!   2. Message text by concatenating `RT_STRING[(idComponent as i16 as i32)]`
//!      followed by `RT_STRING[(effective_msg_id as i16 as i32)]` into a 512-WCHAR
//!      (`0x200`) buffer (maximum 511 UTF-16 code units).
//!
//! # Scope and limits
//! - Strictly guest-local: reads `%SystemRoot%\System32\odbcint.dll` only as a
//!   bounded regular disk data file through the guest VFS (`kernel32::file`),
//!   parses PE32/PE32+ `RT_STRING` resources in safe checked Rust, and never
//!   maps executable code, relocates images, or invokes `DllMain`.
//! - Zero invented fallback strings: if `odbcint.dll` is absent, oversized,
//!   malformed, or lacks valid caller-referenced SQLSTATE or message string
//!   resources, no diagnostic record is synthesized or enqueued.
//! - Lock-order invariant: `odbc_state()` is never held across guest VFS file
//!   I/O; per-handle mutual exclusion and re-entrancy use `odbc157`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::mem::{offset_of, size_of};
use std::os::unix::fs::FileExt;
use std::ptr::read_unaligned;

use crate::kernel32::file::{create_file, get_file, FileKind, FILE_ATTRIBUTE_NORMAL};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::string::GetUserDefaultUILanguage;
use crate::kernel32::sysinfo::GetSystemDirectoryW;
use crate::kernel32::threads::CloseHandle;
use crate::teb;

use super::{
    odbc_state, DiagRecord, OdbcHandle, SQLHANDLE, SQLINTEGER, SQLLEN, SQLUSMALLINT, SQL_OV_ODBC2,
};

const GENERIC_READ: u32 = 0x8000_0000;
const OPEN_EXISTING: u32 = 3;

const SQL_ROW_NUMBER_UNKNOWN: SQLLEN = -2;
const SQL_COLUMN_NUMBER_UNKNOWN: SQLINTEGER = -2;
const MSG_ID_USE_STATE: u16 = 0xFFFF;

const MAX_SYS_DIR_CHARS: usize = 0x209; // 521 WCHARs (retail 0x18000a883)
const MAX_MSG_BUF_CHARS: usize = 0x200; // 512 WCHARs (retail 0x18003b7c7)
const MAX_ODBCINT_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PE_SECTIONS: usize = 96;
const MAX_RSRC_DIR_ENTRIES: usize = 4096;
const MAX_STRING_BLOCK_BYTES: usize = 256 * 1024;
const MAX_DIAG_RECORDS: usize = 4096;

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D; // "MZ"
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550; // "PE\0\0"
const IMAGE_NT_OPTIONAL_HDR32_MAGIC: u16 = 0x010B;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;
const RT_STRING_TYPE: u32 = 6;
const LANG_NEUTRAL: u16 = 0x0000;
const LANG_EN_US: u16 = 0x0409;

/// Verified 40-byte (`0x28`) retail `odbc32.dll!PostODBCComponentError`
/// parameter block (`0x18003b600`, `0x18003b670`, `odbccr32.dll` `0x18000238f`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PostODBCComponentErrorParams {
    pub cb_size: u32,
    pub _pad0: u32,
    pub handle: SQLHANDLE,
    pub component_id: SQLUSMALLINT,
    pub state_id: SQLUSMALLINT,
    pub msg_id: SQLUSMALLINT,
    pub _pad1: u16,
    pub row_number: SQLLEN,
    pub col_number: SQLINTEGER,
    pub _pad2: u32,
}

const _: () = assert!(size_of::<PostODBCComponentErrorParams>() == 0x28);
const _: () = assert!(offset_of!(PostODBCComponentErrorParams, cb_size) == 0x00);
const _: () = assert!(offset_of!(PostODBCComponentErrorParams, handle) == 0x08);
const _: () = assert!(offset_of!(PostODBCComponentErrorParams, component_id) == 0x10);
const _: () = assert!(offset_of!(PostODBCComponentErrorParams, state_id) == 0x12);
const _: () = assert!(offset_of!(PostODBCComponentErrorParams, msg_id) == 0x14);
const _: () = assert!(offset_of!(PostODBCComponentErrorParams, row_number) == 0x18);
const _: () = assert!(offset_of!(PostODBCComponentErrorParams, col_number) == 0x20);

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

#[derive(Clone, Copy)]
struct PeSection {
    virtual_size: u32,
    virtual_address: u32,
    raw_size: u32,
    raw_ptr: u32,
}

struct PeStringTable<'a> {
    bytes: &'a [u8],
    sections: Vec<PeSection>,
    rsrc: &'a [u8],
}

impl<'a> PeStringTable<'a> {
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

    fn pick_lang_data_entry(&self, lang_dir_off: usize, preferred_lang: u16) -> Option<usize> {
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
            // Language leaves must be integer IDs pointing to IMAGE_RESOURCE_DATA_ENTRY.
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
            } else if lang_id == LANG_EN_US && en_us.is_none() {
                en_us = Some(data_off);
            } else if lang_id == LANG_NEUTRAL && neutral.is_none() {
                neutral = Some(data_off);
            }
        }

        exact_pref.or(en_us).or(neutral).or(first_valid)
    }

    fn load_string_units(&self, res_id: u16, max_cch: usize, preferred_lang: u16) -> Option<Vec<u16>> {
        if max_cch <= 1 {
            return None;
        }
        // Level 0: Type directory -> RT_STRING (6)
        let type_entry = self.find_id_entry(0, RT_STRING_TYPE)?;
        if (type_entry & 0x8000_0000) == 0 {
            return None;
        }
        let name_dir_off = (type_entry & 0x7FFF_FFFF) as usize;

        // Level 1: String block directory -> (res_id >> 4) + 1
        let block_id = ((res_id as u32) >> 4) + 1;
        let block_entry = self.find_id_entry(name_dir_off, block_id)?;
        if (block_entry & 0x8000_0000) == 0 {
            return None;
        }
        let lang_dir_off = (block_entry & 0x7FFF_FFFF) as usize;

        // Level 2: Language directory -> IMAGE_RESOURCE_DATA_ENTRY
        let data_entry_off = self.pick_lang_data_entry(lang_dir_off, preferred_lang)?;
        let data_rva = rd_u32(self.rsrc, data_entry_off)?;
        let data_size = rd_u32(self.rsrc, data_entry_off.checked_add(4)?)? as usize;
        if data_size < 2 || data_size > MAX_STRING_BLOCK_BYTES {
            return None;
        }
        let block = rva_to_slice(self.bytes, &self.sections, data_rva, data_size)?;

        // Walk length-prefixed UTF-16LE entries 0..=(res_id & 0x0F).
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
                let take = entry_len.min(max_cch - 1);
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

/// Reads `%SystemRoot%\System32\odbcint.dll` strictly as a bounded regular
/// disk data file from the guest VFS without loading or executing code.
unsafe fn read_guest_odbcint_bytes() -> Option<Vec<u8>> {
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
    let odbcint_path = format!("{trimmed}\\odbcint.dll");

    let handle = create_file(
        &odbcint_path,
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
    if file_len < 64 || file_len > MAX_ODBCINT_FILE_BYTES {
        return None;
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(file_len as usize).ok()?;
    buf.resize(file_len as usize, 0);
    file_obj.file().read_exact_at(&mut buf, 0).ok()?;
    Some(buf)
}

/// Resolves the owning environment's `SQL_ATTR_ODBC_VERSION` for any live
/// ODBC handle (`ENV`, `DBC`, `STMT`, or `DESC`).
fn resolve_handle_odbc_version(
    handles: &HashMap<usize, OdbcHandle>,
    handle_id: usize,
) -> Option<usize> {
    let env_id = match handles.get(&handle_id)? {
        OdbcHandle::Env(env) => return Some(env.odbc_version),
        OdbcHandle::Dbc(dbc) => dbc.env_id,
        OdbcHandle::Stmt(stmt) => match handles.get(&stmt.dbc_id)? {
            OdbcHandle::Dbc(dbc) => dbc.env_id,
            _ => return None,
        },
        OdbcHandle::Desc(desc) => match handles.get(&desc.dbc_id)? {
            OdbcHandle::Dbc(dbc) => dbc.env_id,
            _ => return None,
        },
    };
    match handles.get(&env_id)? {
        OdbcHandle::Env(env) => Some(env.odbc_version),
        _ => None,
    }
}

/// Retail `RetrieveErrInfo` (`0x18003b721..0x18003b7fb`) resource resolution:
/// - SQLSTATE ID = `(state_id as i16 as i32) + (1 if ODBC2 else 2)`
/// - Message = `RT_STRING[(component_id as i16)] + RT_STRING[(effective_msg_id as i16)]`
///   into a 512-WCHAR (`0x200`) buffer (max 511 UTF-16 code units), where
///   `effective_msg_id = if msg_id == 0xFFFF { state_id } else { msg_id }`.
/// Returns `None` if `odbcint.dll` is missing/corrupt or lacks a valid 5-char
/// ASCII SQLSTATE or non-empty message string (never fabricates fallback text).
unsafe fn resolve_odbcint_diagnostic(
    odbc_version: usize,
    component_id: u16,
    state_id: u16,
    msg_id: u16,
) -> Option<([u8; 5], String)> {
    let pe_bytes = read_guest_odbcint_bytes()?;
    let table = PeStringTable::parse(&pe_bytes)?;
    let preferred_lang = GetUserDefaultUILanguage();

    // Retail pEnv+0xb4: 1 for SQL_OV_ODBC2 (2), 2 for SQL_OV_ODBC3 / 3.80 / unset.
    let version_offset: i32 = if odbc_version == SQL_OV_ODBC2 { 1 } else { 2 };
    let sqlstate_res_id = u16::try_from((state_id as i16 as i32) + version_offset).ok()?;

    // SQLSTATE must resolve to an exact 5-character ASCII alphanumeric code.
    let state_units = table.load_string_units(sqlstate_res_id, 64, preferred_lang)?;
    if state_units.len() != 5 {
        return None;
    }
    let mut sqlstate = [0u8; 5];
    for (i, &u) in state_units.iter().enumerate() {
        if u > 0x7F || !(u as u8).is_ascii_alphanumeric() {
            return None;
        }
        sqlstate[i] = u as u8;
    }

    // Retail AddError (0x18003a684): wMsgId == 0xFFFF reuses wStateId.
    let effective_msg_raw = if msg_id == MSG_ID_USE_STATE {
        state_id
    } else {
        msg_id
    };

    // Retail RetrieveErrInfo (0x18003b7b7..0x18003b7f9): signed 16-bit IDs
    // concatenated into a 0x200-WCHAR stack buffer (max 511 chars + NUL).
    let mut combined = Vec::new();
    if let Ok(comp_res_id) = u16::try_from(component_id as i16 as i32) {
        if let Some(prefix) = table.load_string_units(comp_res_id, MAX_MSG_BUF_CHARS, preferred_lang)
        {
            combined.extend_from_slice(&prefix);
        }
    }
    let remaining = MAX_MSG_BUF_CHARS.saturating_sub(combined.len());
    if remaining > 1 {
        if let Ok(msg_res_id) = u16::try_from(effective_msg_raw as i16 as i32) {
            if let Some(body) = table.load_string_units(msg_res_id, remaining, preferred_lang) {
                combined.extend_from_slice(&body);
            }
        }
    }
    if let Some(nul_pos) = combined.iter().position(|&u| u == 0) {
        combined.truncate(nul_pos);
    }
    if combined.is_empty() {
        return None;
    }
    let message = String::from_utf16_lossy(&combined);
    Some((sqlstate, message))
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via misc/odbc32.rs `// @exports`)
// ---------------------------------------------------------------------------

/// `void WINAPI PostODBCComponentError(const PostODBCComponentErrorParams *params)`
///
/// Resolves `wStateId`, `idComponent`, and `wMsgId` against guest-supplied
/// `%SystemRoot%\System32\odbcint.dll` `RT_STRING` resources and appends a
/// `DiagRecord` to `params->hHandle`'s diagnostic queue under the handle's
/// recursive lock.
pub unsafe extern "win64" fn PostODBCComponentError(
    params: *const PostODBCComponentErrorParams,
) {
    if params.is_null()
        || inaccessible(
            params as usize,
            size_of::<PostODBCComponentErrorParams>(),
            false,
        )
        .is_some()
    {
        return;
    }
    let p = read_unaligned(params);
    if p.cb_size != size_of::<PostODBCComponentErrorParams>() as u32 || p.handle.is_null() {
        return;
    }

    let _guard = super::odbc157::lock_any_handle_guard(p.handle);

    let odbc_version = {
        let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(ver) = resolve_handle_odbc_version(&st.handles, p.handle as usize) else {
            return;
        };
        ver
    };

    let Some((sqlstate_bytes, message)) =
        resolve_odbcint_diagnostic(odbc_version, p.component_id, p.state_id, p.msg_id)
    else {
        return;
    };
    let Ok(sqlstate_str) = std::str::from_utf8(&sqlstate_bytes) else {
        return;
    };

    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(obj) = st.handles.get_mut(&(p.handle as usize)) else {
        return;
    };
    if obj.diag().len() >= MAX_DIAG_RECORDS {
        return;
    }
    let mut rec = DiagRecord::new(sqlstate_str, 0, message);
    rec.row = p.row_number;
    rec.column = p.col_number;
    obj.diag_mut().push(rec);
}

/// `void WINAPI PostODBCError(SQLUSMALLINT component_id, SQLHANDLE handle, SQLUSMALLINT state_id, SQLUSMALLINT msg_id)`
///
/// Builds a 40-byte `PostODBCComponentErrorParams` with `cbSize = 0x28`,
/// `rowNumber = SQL_ROW_NUMBER_UNKNOWN (-2)`, and
/// `colNumber = SQL_COLUMN_NUMBER_UNKNOWN (-2)`, then delegates to
/// [`PostODBCComponentError`].
pub unsafe extern "win64" fn PostODBCError(
    component_id: SQLUSMALLINT,
    handle: SQLHANDLE,
    state_id: SQLUSMALLINT,
    msg_id: SQLUSMALLINT,
) {
    let params = PostODBCComponentErrorParams {
        cb_size: size_of::<PostODBCComponentErrorParams>() as u32,
        _pad0: 0,
        handle,
        component_id,
        state_id,
        msg_id,
        _pad1: 0,
        row_number: SQL_ROW_NUMBER_UNKNOWN,
        col_number: SQL_COLUMN_NUMBER_UNKNOWN,
        _pad2: 0,
    };
    PostODBCComponentError(&params);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::ptr::{null_mut, write_unaligned};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::misc::odbc32::odbc157::LockHandle;
    use crate::misc::odbc32::retail::{SearchStatusCode, VFreeErrors, ValidateErrorQueue};
    use crate::misc::odbc32::{
        SQLAllocHandle, SQLDisconnect, SQLDriverConnectW, SQLErrorW, SQLFreeHandle,
        SQLGetDiagFieldW, SQLGetDiagRecA, SQLGetDiagRecW, SQLSetEnvAttr, SQLPOINTER, SQLRETURN,
        SQLSMALLINT, SQL_ATTR_ODBC_VERSION, SQL_DIAG_COLUMN_NUMBER, SQL_DIAG_MESSAGE_TEXT,
        SQL_DIAG_NATIVE, SQL_DIAG_NUMBER, SQL_DIAG_RETURNCODE, SQL_DIAG_ROW_NUMBER,
        SQL_DIAG_SQLSTATE, SQL_ERROR, SQL_HANDLE_DBC, SQL_HANDLE_DESC, SQL_HANDLE_ENV,
        SQL_HANDLE_STMT, SQL_NO_DATA, SQL_NTS, SQL_OV_ODBC2, SQL_OV_ODBC3, SQL_OV_ODBC3_80,
        SQL_SUCCESS, SQL_SUCCESS_WITH_INFO,
    };
    use crate::strings::{from_wide, to_wide_z};
    use crate::types::{BOOL, FALSE, LPCWSTR, TRUE};

    const PAGE_STRIDE: usize = 0x4000;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "aw2_odbc_msg187_{}_{}_{}",
                tag,
                std::process::id(),
                n
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Builds a valid synthetic PE32 or PE32+ resource-only DLL containing
    /// caller-supplied `RT_STRING` blocks for arbitrary 16-bit string IDs.
    fn build_synthetic_odbcint_pe(
        pe32_plus: bool,
        lang_id: u16,
        entries: &[(u16, &str)],
    ) -> Vec<u8> {
        let mut blocks: BTreeMap<u16, [&str; 16]> = BTreeMap::new();
        for &(id, text) in entries {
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

        let n = blocks.len();
        let root_off = 0usize;
        let name_dir_off = 16 + 8; // 1 type entry (RT_STRING)
        let lang_dirs_base = name_dir_off + 16 + n * 8;
        let data_entries_base = lang_dirs_base + n * (16 + 8);
        let mut blobs_base = data_entries_base + n * 16;
        blobs_base = (blobs_base + 3) & !3;

        let mut rsrc = vec![0u8; blobs_base];

        // Level 0: Root directory (1 ID entry: RT_STRING = 6 -> name_dir_off)
        put16(&mut rsrc, root_off + 14, 1);
        put32(&mut rsrc, root_off + 16, RT_STRING_TYPE);
        put32(&mut rsrc, root_off + 20, 0x8000_0000 | (name_dir_off as u32));

        // Level 1: Block directory (n ID entries)
        put16(&mut rsrc, name_dir_off + 14, n as u16);

        for (i, (&block_id, strings)) in blocks.iter().enumerate() {
            let lang_dir_off = lang_dirs_base + i * 24;
            let data_entry_off = data_entries_base + i * 16;

            // Name entry -> lang dir
            put32(&mut rsrc, name_dir_off + 16 + i * 8, block_id as u32);
            put32(
                &mut rsrc,
                name_dir_off + 20 + i * 8,
                0x8000_0000 | (lang_dir_off as u32),
            );

            // Level 2: Language dir (1 ID entry -> data_entry_off)
            put16(&mut rsrc, lang_dir_off + 14, 1);
            put32(&mut rsrc, lang_dir_off + 16, lang_id as u32);
            put32(&mut rsrc, lang_dir_off + 20, data_entry_off as u32);

            // Encode 16 Pascal UTF-16LE strings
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

            // IMAGE_RESOURCE_DATA_ENTRY
            put32(&mut rsrc, data_entry_off, RSRC_RVA + blob_off);
            put32(&mut rsrc, data_entry_off + 4, blob_len);
        }

        let rsrc_vsize = rsrc.len() as u32;
        let rsrc_raw_size = ((rsrc.len() + 0x1FF) & !0x1FF) as u32;
        let size_of_image = RSRC_RVA + ((rsrc_vsize + 0xFFF) & !0xFFF);

        let mut pe = vec![0u8; RSRC_RAW_OFF + rsrc_raw_size as usize];
        // DOS header
        pe[0] = b'M';
        pe[1] = b'Z';
        put32(&mut pe, 0x3C, 0x40);
        // PE signature + COFF header at 0x40
        pe[0x40..0x44].copy_from_slice(b"PE\0\0");
        let (machine, opt_size, opt_magic, num_rva_rel, dd_rel): (u16, u16, u16, usize, usize) =
            if pe32_plus {
                (0x8664, 240, IMAGE_NT_OPTIONAL_HDR64_MAGIC, 108, 112)
            } else {
                (0x014C, 224, IMAGE_NT_OPTIONAL_HDR32_MAGIC, 92, 96)
            };
        put16(&mut pe, 0x44, machine);
        put16(&mut pe, 0x46, 1); // NumberOfSections
        put16(&mut pe, 0x54, opt_size);
        put16(&mut pe, 0x56, 0x2102); // DLL | EXECUTABLE

        let opt_off = 0x58usize;
        put16(&mut pe, opt_off, opt_magic);
        put32(&mut pe, opt_off + 56, size_of_image);
        put32(&mut pe, opt_off + 60, RSRC_RAW_OFF as u32);
        put32(&mut pe, opt_off + num_rva_rel, 16);
        // DataDirectory[2] = Resource table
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

    unsafe fn alloc_stack_with_version(
        odbc_ver: Option<usize>,
    ) -> (SQLHANDLE, SQLHANDLE, SQLHANDLE, SQLHANDLE) {
        let mut env: SQLHANDLE = null_mut();
        assert_eq!(
            SQLAllocHandle(SQL_HANDLE_ENV, null_mut(), &mut env),
            SQL_SUCCESS
        );
        if let Some(v) = odbc_ver {
            assert_eq!(
                SQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, v as SQLPOINTER, 0),
                SQL_SUCCESS
            );
        }
        let mut dbc: SQLHANDLE = null_mut();
        let mut stmt: SQLHANDLE = null_mut();
        let mut desc: SQLHANDLE = null_mut();
        if odbc_ver.is_some() {
            assert_eq!(SQLAllocHandle(SQL_HANDLE_DBC, env, &mut dbc), SQL_SUCCESS);
            let conn = to_wide_z("DRIVER={SQLite3 ODBC Driver};DATABASE=:memory:;");
            assert_eq!(
                SQLDriverConnectW(
                    dbc,
                    null_mut(),
                    conn.as_ptr(),
                    SQL_NTS as SQLSMALLINT,
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                ),
                SQL_SUCCESS
            );
            assert_eq!(SQLAllocHandle(SQL_HANDLE_STMT, dbc, &mut stmt), SQL_SUCCESS);
            assert_eq!(SQLAllocHandle(SQL_HANDLE_DESC, dbc, &mut desc), SQL_SUCCESS);
        }
        (env, dbc, stmt, desc)
    }

    unsafe fn free_stack(env: SQLHANDLE, dbc: SQLHANDLE, stmt: SQLHANDLE, desc: SQLHANDLE) {
        if !desc.is_null() {
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, desc), SQL_SUCCESS);
        }
        if !stmt.is_null() {
            assert_eq!(SQLFreeHandle(SQL_HANDLE_STMT, stmt), SQL_SUCCESS);
        }
        if !dbc.is_null() {
            assert_eq!(SQLDisconnect(dbc), SQL_SUCCESS);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DBC, dbc), SQL_SUCCESS);
        }
        if !env.is_null() {
            assert_eq!(SQLFreeHandle(SQL_HANDLE_ENV, env), SQL_SUCCESS);
        }
    }

    unsafe fn diag_count(handle_type: SQLSMALLINT, handle: SQLHANDLE) -> SQLINTEGER {
        let mut n: SQLINTEGER = -99;
        assert_eq!(
            SQLGetDiagFieldW(
                handle_type,
                handle,
                0,
                SQL_DIAG_NUMBER,
                (&mut n as *mut SQLINTEGER).cast(),
                0,
                null_mut(),
            ),
            SQL_SUCCESS
        );
        n
    }

    #[test]
    fn exports_registered_named_only_and_abi_signatures_verified() {
        let _: unsafe extern "win64" fn(*const PostODBCComponentErrorParams) =
            PostODBCComponentError;
        let _: unsafe extern "win64" fn(SQLUSMALLINT, SQLHANDLE, SQLUSMALLINT, SQLUSMALLINT) =
            PostODBCError;

        let p_comp = crate::lookup("odbc32.dll", "PostODBCComponentError")
            .expect("PostODBCComponentError");
        let p_err = crate::lookup("odbc32.dll", "PostODBCError").expect("PostODBCError");
        assert_eq!(p_comp, PostODBCComponentError as *const ());
        assert_eq!(p_err, PostODBCError as *const ());
        assert!(!crate::is_wine_stub(p_comp));
        assert!(!crate::is_wine_stub(p_err));

        // Wine 12 assigns neither export an ordinal; must not claim #93/#94 or #89/#90.
        for ord in [89u16, 90, 93, 94] {
            if let Some(fp) = crate::lookup_ordinal("odbc32.dll", ord) {
                assert_ne!(fp, p_comp, "ordinal #{ord} must not alias PostODBCComponentError");
                assert_ne!(fp, p_err, "ordinal #{ord} must not alias PostODBCError");
            }
        }
    }

    #[test]
    fn missing_corrupt_and_invalid_inputs_never_fabricate_diagnostics() {
        let sys_dir = TempDirGuard::new("invalid");
        let _mount = crate::path::tests::scoped_mount_for_test(r"C:\Windows\System32", &sys_dir.0);
        let dll_path = sys_dir.0.join("odbcint.dll");

        unsafe {
            let (env, dbc, stmt, desc) = alloc_stack_with_version(Some(SQL_OV_ODBC3));
            teb::set_last_error(0x1870_0001);

            // 1. Missing odbcint.dll -> zero fabricated diagnostics.
            PostODBCError(0x0300, stmt, 0x0194, MSG_ID_USE_STATE);
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 0);
            assert_eq!(teb::last_error(), 0x1870_0001);

            // 2. Non-PE garbage & truncated PE -> zero fabricated diagnostics.
            std::fs::write(&dll_path, b"not a PE resource dll at all").unwrap();
            PostODBCError(0x0300, stmt, 0x0194, MSG_ID_USE_STATE);
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 0);

            let mut valid = build_synthetic_odbcint_pe(
                true,
                LANG_EN_US,
                &[
                    (0x0300, "[Comp] "),
                    (0x0194, "Msg text"),
                    (0x0195, "S1010"),
                    (0x0196, "HY010"),
                    (0x0202, "BAD"),        // invalid: 3 chars, not 5-char SQLSTATE
                    (0x0206, "HY\u{2603}10"), // invalid: non-ASCII SQLSTATE
                    (0x0212, "HY099"),      // valid SQLSTATE but no msg at 0x0210 or 0x0999
                ],
            );
            // Truncate inside .rsrc
            std::fs::write(&dll_path, &valid[..0x240]).unwrap();
            PostODBCError(0x0300, stmt, 0x0194, MSG_ID_USE_STATE);
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 0);

            // Write valid synthetic PE, then test missing/corrupt IDs and bad params.
            std::fs::write(&dll_path, &valid).unwrap();

            // Missing SQLSTATE ID (0x0500 + 2 absent) -> zero fallback, even if component exists.
            PostODBCError(0x0300, stmt, 0x0500, 0x0194);
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 0);

            // Corrupt SQLSTATE strings (short or non-ASCII) -> rejected.
            PostODBCError(0x0300, stmt, 0x0200, 0x0194);
            PostODBCError(0x0300, stmt, 0x0204, 0x0194);
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 0);

            // Both component and message missing (total == 0) -> rejected.
            PostODBCError(0x0998, stmt, 0x0210, 0x0999);
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 0);

            // Signed 16-bit negative state_id (0x8000 -> -32768 + 2 < 0) -> rejected.
            PostODBCError(0x0300, stmt, 0x8000, 0x0194);
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 0);

            // Invalid parameter pointers, cbSize mismatches, NULL/bogus handles.
            PostODBCComponentError(null_mut());
            for bad_cb in [0u32, 0x20, 0x27, 0x29, 0x40] {
                let bad = PostODBCComponentErrorParams {
                    cb_size: bad_cb,
                    _pad0: 0,
                    handle: stmt,
                    component_id: 0x0300,
                    state_id: 0x0194,
                    msg_id: MSG_ID_USE_STATE,
                    _pad1: 0,
                    row_number: 1,
                    col_number: 1,
                    _pad2: 0,
                };
                PostODBCComponentError(&bad);
            }
            PostODBCError(0x0300, null_mut(), 0x0194, MSG_ID_USE_STATE);
            PostODBCError(0x0300, 0xDEAD_BEEFusize as SQLHANDLE, 0x0194, MSG_ID_USE_STATE);
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 0);

            // PAGE_NOACCESS and RW->NOACCESS straddling parameter blocks.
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
            PostODBCComponentError(guard.cast());
            PostODBCComponentError(guard.sub(16).cast());
            assert_eq!(VirtualFree(pages, 0, MEM_RELEASE), TRUE);
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 0);
            assert_eq!(teb::last_error(), 0x1870_0001);

            // Corrupt PE signature keeps rejecting cleanly.
            valid[0x40] = b'X';
            std::fs::write(&dll_path, &valid).unwrap();
            PostODBCError(0x0300, stmt, 0x0194, MSG_ID_USE_STATE);
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 0);

            free_stack(env, dbc, stmt, desc);
            // Freed handle is ignored even with valid PE restored.
            valid[0x40] = b'P';
            std::fs::write(&dll_path, &valid).unwrap();
            PostODBCError(0x0300, stmt, 0x0194, MSG_ID_USE_STATE);
        }
    }

    static VALIDATE_SEEN: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn accept_all_cb(state: LPCWSTR) -> BOOL {
        assert!(!state.is_null());
        VALIDATE_SEEN.fetch_add(1, Ordering::Relaxed);
        TRUE
    }

    #[test]
    fn resolves_odbc2_odbc3_pe32_truncation_unaligned_and_all_handle_types() {
        let sys_dir = TempDirGuard::new("valid");
        let _mount = crate::path::tests::scoped_mount_for_test(r"C:\Windows\System32", &sys_dir.0);
        let dll_path = sys_dir.0.join("odbcint.dll");

        let long_prefix = "P".repeat(300);
        let long_body = "B".repeat(300);
        let pe64 = build_synthetic_odbcint_pe(
            true,
            LANG_EN_US,
            &[
                (0x0300, "[SynthCursor] "),
                (0x0880, "[SynthDM] "),
                (0x0881, "[SynthAsync] "),
                (0x0194, "Cursor sequence fault"),
                (0x0195, "S1010"), // ODBC 2.x SQLSTATE (0x0194 + 1)
                (0x0196, "HY010"), // ODBC 3.x SQLSTATE (0x0194 + 2)
                (0x019C, "Warning body"),
                (0x019D, "01004"),
                (0x019E, "01004"),
                (0x0244, "Explicit override body"),
                (0x0400, &long_prefix),
                (0x0410, &long_body),
                (0x0411, "S1090"),
                (0x0412, "HY090"),
            ],
        );
        std::fs::write(&dll_path, &pe64).unwrap();

        unsafe {
            // 1. ODBC 3.x full stack (ENV, DBC, STMT, DESC)
            let (env3, dbc3, stmt3, desc3) = alloc_stack_with_version(Some(SQL_OV_ODBC3));

            // PostODBCError with wMsgId = 0xFFFF reuses wStateId (0x0194) and sets row/col = -2.
            PostODBCError(0x0300, stmt3, 0x0194, MSG_ID_USE_STATE);

            // PostODBCComponentError via unaligned 40-byte buffer with explicit wMsgId & row/col.
            let comp_params = PostODBCComponentErrorParams {
                cb_size: size_of::<PostODBCComponentErrorParams>() as u32,
                _pad0: 0,
                handle: stmt3,
                component_id: 0x0881,
                state_id: 0x019C,
                msg_id: 0x0244,
                _pad1: 0,
                row_number: 42,
                col_number: 7,
                _pad2: 0,
            };
            let mut raw = [0xAAu8; size_of::<PostODBCComponentErrorParams>() + 4];
            let unaligned = raw.as_mut_ptr().add(1).cast::<PostODBCComponentErrorParams>();
            write_unaligned(unaligned, comp_params);
            PostODBCComponentError(unaligned);
            assert_eq!(raw[0], 0xAA);

            // Message-only (missing component ID 0x0777) + 511-WCHAR truncation (300 + 300 -> 511).
            PostODBCError(0x0777, stmt3, 0x0194, 0x0244);
            PostODBCError(0x0400, stmt3, 0x0410, MSG_ID_USE_STATE);

            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt3), 4);

            // Record 1: PostODBCError (ODBC 3 -> 0x0194 + 2 = "HY010", row=-2, col=-2, native=0)
            let mut st_w = [0u16; 8];
            let mut msg_w = [0u16; 600];
            let mut native: SQLINTEGER = -1;
            let mut tlen: SQLSMALLINT = -1;
            assert_eq!(
                SQLGetDiagRecW(
                    SQL_HANDLE_STMT,
                    stmt3,
                    1,
                    st_w.as_mut_ptr(),
                    &mut native,
                    msg_w.as_mut_ptr(),
                    msg_w.len() as SQLSMALLINT,
                    &mut tlen,
                ),
                SQL_SUCCESS
            );
            assert_eq!(from_wide(st_w.as_ptr()), "HY010");
            assert_eq!(native, 0);
            assert_eq!(from_wide(msg_w.as_ptr()), "[SynthCursor] Cursor sequence fault");

            let mut row: SQLLEN = 0;
            let mut col: SQLINTEGER = 0;
            let mut rc_hdr: SQLRETURN = 0;
            assert_eq!(
                SQLGetDiagFieldW(
                    SQL_HANDLE_STMT,
                    stmt3,
                    1,
                    SQL_DIAG_ROW_NUMBER,
                    (&mut row as *mut SQLLEN).cast(),
                    0,
                    null_mut(),
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLGetDiagFieldW(
                    SQL_HANDLE_STMT,
                    stmt3,
                    1,
                    SQL_DIAG_COLUMN_NUMBER,
                    (&mut col as *mut SQLINTEGER).cast(),
                    0,
                    null_mut(),
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLGetDiagFieldW(
                    SQL_HANDLE_STMT,
                    stmt3,
                    0,
                    SQL_DIAG_RETURNCODE,
                    (&mut rc_hdr as *mut SQLRETURN).cast(),
                    0,
                    null_mut(),
                ),
                SQL_SUCCESS
            );
            assert_eq!(row, -2);
            assert_eq!(col, -2);
            assert_eq!(rc_hdr, SQL_ERROR);

            // Record 2: PostODBCComponentError ("01004", explicit msg, row=42, col=7) via ANSI too.
            let mut st_a = [0u8; 8];
            let mut msg_a = [0u8; 128];
            assert_eq!(
                SQLGetDiagRecA(
                    SQL_HANDLE_STMT,
                    stmt3,
                    2,
                    st_a.as_mut_ptr(),
                    &mut native,
                    msg_a.as_mut_ptr(),
                    msg_a.len() as SQLSMALLINT,
                    &mut tlen,
                ),
                SQL_SUCCESS
            );
            assert_eq!(&st_a[..5], b"01004");
            assert_eq!(native, 0);
            assert_eq!(
                &msg_a[..tlen as usize],
                b"[SynthAsync] Explicit override body"
            );
            assert_eq!(
                SQLGetDiagFieldW(
                    SQL_HANDLE_STMT,
                    stmt3,
                    2,
                    SQL_DIAG_ROW_NUMBER,
                    (&mut row as *mut SQLLEN).cast(),
                    0,
                    null_mut(),
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLGetDiagFieldW(
                    SQL_HANDLE_STMT,
                    stmt3,
                    2,
                    SQL_DIAG_COLUMN_NUMBER,
                    (&mut col as *mut SQLINTEGER).cast(),
                    0,
                    null_mut(),
                ),
                SQL_SUCCESS
            );
            assert_eq!(row, 42);
            assert_eq!(col, 7);

            // Record 3: missing component -> message body alone.
            assert_eq!(
                SQLGetDiagRecW(
                    SQL_HANDLE_STMT,
                    stmt3,
                    3,
                    st_w.as_mut_ptr(),
                    &mut native,
                    msg_w.as_mut_ptr(),
                    msg_w.len() as SQLSMALLINT,
                    &mut tlen,
                ),
                SQL_SUCCESS
            );
            assert_eq!(from_wide(st_w.as_ptr()), "HY010");
            assert_eq!(from_wide(msg_w.as_ptr()), "Explicit override body");

            // Record 4: 300 + 300 WCHARs truncated to 511 (0x200 - 1) matching retail RetrieveErrInfo.
            assert_eq!(
                SQLGetDiagRecW(
                    SQL_HANDLE_STMT,
                    stmt3,
                    4,
                    st_w.as_mut_ptr(),
                    &mut native,
                    msg_w.as_mut_ptr(),
                    msg_w.len() as SQLSMALLINT,
                    &mut tlen,
                ),
                SQL_SUCCESS
            );
            assert_eq!(from_wide(st_w.as_ptr()), "HY090");
            assert_eq!(tlen as usize, MAX_MSG_BUF_CHARS - 1);
            let truncated = from_wide(msg_w.as_ptr());
            assert_eq!(truncated.len(), 511);
            assert!(truncated.starts_with(&long_prefix));
            assert!(truncated[300..].bytes().all(|b| b == b'B'));

            // SearchStatusCode + ValidateErrorQueue + SQLErrorW FIFO pop + VFreeErrors.
            assert_eq!(SearchStatusCode(stmt3, to_wide_z("hy010").as_ptr()), TRUE);
            assert_eq!(SearchStatusCode(stmt3, to_wide_z("01004").as_ptr()), TRUE);
            VALIDATE_SEEN.store(0, Ordering::Relaxed);
            assert_eq!(
                ValidateErrorQueue(stmt3, accept_all_cb as *const c_void),
                TRUE
            );
            assert_eq!(VALIDATE_SEEN.load(Ordering::Relaxed), 4);
            assert_eq!(
                SQLErrorW(
                    null_mut(),
                    null_mut(),
                    stmt3,
                    st_w.as_mut_ptr(),
                    &mut native,
                    msg_w.as_mut_ptr(),
                    msg_w.len() as SQLSMALLINT,
                    &mut tlen,
                ),
                SQL_SUCCESS
            );
            assert_eq!(from_wide(st_w.as_ptr()), "HY010");
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt3), 3);
            // Next head is "01004" -> SQL_DIAG_RETURNCODE == SQL_SUCCESS_WITH_INFO.
            assert_eq!(
                SQLGetDiagFieldW(
                    SQL_HANDLE_STMT,
                    stmt3,
                    0,
                    SQL_DIAG_RETURNCODE,
                    (&mut rc_hdr as *mut SQLRETURN).cast(),
                    0,
                    null_mut(),
                ),
                SQL_SUCCESS
            );
            assert_eq!(rc_hdr, SQL_SUCCESS_WITH_INFO);
            VFreeErrors(stmt3);
            assert_eq!(
                SQLGetDiagRecW(
                    SQL_HANDLE_STMT,
                    stmt3,
                    1,
                    st_w.as_mut_ptr(),
                    &mut native,
                    msg_w.as_mut_ptr(),
                    msg_w.len() as SQLSMALLINT,
                    &mut tlen,
                ),
                SQL_NO_DATA
            );

            // Also verify ENV, DBC, and DESC handles directly.
            for &(ht, h) in &[
                (SQL_HANDLE_ENV, env3),
                (SQL_HANDLE_DBC, dbc3),
                (SQL_HANDLE_DESC, desc3),
            ] {
                PostODBCError(0x0880, h, 0x0194, MSG_ID_USE_STATE);
                let mut f_state = [0u16; 8];
                let mut f_msg = [0u16; 64];
                let mut f_nat: SQLINTEGER = -1;
                let mut f_len: SQLSMALLINT = 0;
                assert_eq!(
                    SQLGetDiagFieldW(
                        ht,
                        h,
                        1,
                        SQL_DIAG_SQLSTATE,
                        f_state.as_mut_ptr().cast(),
                        (f_state.len() * 2) as SQLSMALLINT,
                        &mut f_len,
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(from_wide(f_state.as_ptr()), "HY010");
                assert_eq!(
                    SQLGetDiagFieldW(
                        ht,
                        h,
                        1,
                        SQL_DIAG_MESSAGE_TEXT,
                        f_msg.as_mut_ptr().cast(),
                        (f_msg.len() * 2) as SQLSMALLINT,
                        &mut f_len,
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(from_wide(f_msg.as_ptr()), "[SynthDM] Cursor sequence fault");
                assert_eq!(
                    SQLGetDiagFieldW(
                        ht,
                        h,
                        1,
                        SQL_DIAG_NATIVE,
                        (&mut f_nat as *mut SQLINTEGER).cast(),
                        0,
                        null_mut(),
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(f_nat, 0);
            }

            // 2. ODBC 2.x stack resolves wStateId + 1 ("S1010") on ENV/DBC/STMT/DESC!
            let (env2, dbc2, stmt2, desc2) = alloc_stack_with_version(Some(SQL_OV_ODBC2));
            for &(ht, h) in &[
                (SQL_HANDLE_ENV, env2),
                (SQL_HANDLE_DBC, dbc2),
                (SQL_HANDLE_STMT, stmt2),
                (SQL_HANDLE_DESC, desc2),
            ] {
                PostODBCError(0x0300, h, 0x0194, MSG_ID_USE_STATE);
                assert_eq!(
                    SQLGetDiagRecW(
                        ht,
                        h,
                        1,
                        st_w.as_mut_ptr(),
                        &mut native,
                        msg_w.as_mut_ptr(),
                        msg_w.len() as SQLSMALLINT,
                        &mut tlen,
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(from_wide(st_w.as_ptr()), "S1010");
                assert_eq!(from_wide(msg_w.as_ptr()), "[SynthCursor] Cursor sequence fault");
            }

            // 3. ODBC 3.80 and unconfigured ENV (odbc_version == 0) both resolve wStateId + 2.
            let (env380, dbc380, stmt380, desc380) =
                alloc_stack_with_version(Some(SQL_OV_ODBC3_80));
            PostODBCError(0x0300, stmt380, 0x0194, MSG_ID_USE_STATE);
            assert_eq!(
                SQLGetDiagRecW(
                    SQL_HANDLE_STMT,
                    stmt380,
                    1,
                    st_w.as_mut_ptr(),
                    &mut native,
                    msg_w.as_mut_ptr(),
                    msg_w.len() as SQLSMALLINT,
                    &mut tlen,
                ),
                SQL_SUCCESS
            );
            assert_eq!(from_wide(st_w.as_ptr()), "HY010");

            let (env0, _, _, _) = alloc_stack_with_version(None);
            PostODBCError(0x0300, env0, 0x0194, MSG_ID_USE_STATE);
            assert_eq!(
                SQLGetDiagRecW(
                    SQL_HANDLE_ENV,
                    env0,
                    1,
                    st_w.as_mut_ptr(),
                    &mut native,
                    msg_w.as_mut_ptr(),
                    msg_w.len() as SQLSMALLINT,
                    &mut tlen,
                ),
                SQL_SUCCESS
            );
            assert_eq!(from_wide(st_w.as_ptr()), "HY010");

            // 4. PE32 (0x10B) odbcint.dll dynamic reload with component-only resolution.
            let pe32 = build_synthetic_odbcint_pe(
                false,
                LANG_NEUTRAL,
                &[
                    (0x0310, "[PE32Comp]"),
                    (0x01A1, "S1T00"),
                    (0x01A2, "HYT00"),
                ],
            );
            std::fs::write(&dll_path, &pe32).unwrap();
            VFreeErrors(stmt3);
            PostODBCError(0x0310, stmt3, 0x01A0, 0x0777);
            assert_eq!(
                SQLGetDiagRecW(
                    SQL_HANDLE_STMT,
                    stmt3,
                    1,
                    st_w.as_mut_ptr(),
                    &mut native,
                    msg_w.as_mut_ptr(),
                    msg_w.len() as SQLSMALLINT,
                    &mut tlen,
                ),
                SQL_SUCCESS
            );
            assert_eq!(from_wide(st_w.as_ptr()), "HYT00");
            assert_eq!(from_wide(msg_w.as_ptr()), "[PE32Comp]");

            free_stack(env0, null_mut(), null_mut(), null_mut());
            free_stack(env380, dbc380, stmt380, desc380);
            free_stack(env2, dbc2, stmt2, desc2);
            free_stack(env3, dbc3, stmt3, desc3);
        }
    }

    #[test]
    fn post_odbc_respects_lock_handle_reentrancy_and_peer_exclusion() {
        let sys_dir = TempDirGuard::new("locks");
        let _mount = crate::path::tests::scoped_mount_for_test(r"C:\Windows\System32", &sys_dir.0);
        let pe = build_synthetic_odbcint_pe(
            true,
            LANG_EN_US,
            &[
                (0x0881, "[LockComp] "),
                (0x0194, "Serialized diagnostic"),
                (0x0196, "HY010"),
            ],
        );
        std::fs::write(sys_dir.0.join("odbcint.dll"), &pe).unwrap();

        unsafe {
            let (env, dbc, stmt, desc) = alloc_stack_with_version(Some(SQL_OV_ODBC3));

            // 1. Same-thread LockHandle + PostODBCError + PostODBCComponentError (0x0881) re-enter cleanly.
            LockHandle(stmt, SQL_HANDLE_STMT as SQLINTEGER, TRUE);
            PostODBCError(0x0881, stmt, 0x0194, MSG_ID_USE_STATE);
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 1);

            // 2. Peer thread calling PostODBCError blocks until owner unlocks.
            let started = Arc::new(AtomicBool::new(false));
            let done = Arc::new(AtomicBool::new(false));
            let started_c = Arc::clone(&started);
            let done_c = Arc::clone(&done);
            let stmt_raw = stmt as usize;
            let peer = std::thread::spawn(move || {
                started_c.store(true, Ordering::Release);
                PostODBCError(0x0881, stmt_raw as SQLHANDLE, 0x0194, MSG_ID_USE_STATE);
                done_c.store(true, Ordering::Release);
            });

            while !started.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(30));
            assert!(
                !done.load(Ordering::Acquire),
                "peer PostODBCError bypassed LockHandle"
            );
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 1);

            LockHandle(stmt, SQL_HANDLE_STMT as SQLINTEGER, FALSE);
            peer.join().unwrap();
            assert!(done.load(Ordering::Acquire));
            assert_eq!(diag_count(SQL_HANDLE_STMT, stmt), 2);

            free_stack(env, dbc, stmt, desc);
        }
    }
}
