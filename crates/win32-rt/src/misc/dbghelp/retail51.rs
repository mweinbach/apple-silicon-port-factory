//! Verified guest-local `dbghelp.dll` retail exports (batch 51).
//!
//! # Factual ABI & behavior evidence
//! Static `xcrun llvm-objdump -p/-d/-s` inspection of SHA-256 verified Windows 7 x64
//! `dbghelp.dll` (`13f0c74845318b52b76e6000564b1a99c37de48422b44ac74d034fa222c65a23`)
//! combined with public `DbgHelp.h` / Microsoft Learn documentation:
//!
//! - `SymGetOmapBlockBase` (ord `#1`, RVA `0x4c610`, helper `0x5e640`):
//!   `BOOL WINAPI SymGetOmapBlockBase(HANDLE hProcess, DWORD64 BaseAddr, PDWORD64 BaseOfBlock)`.
//!   Resolves the initialized `SymInitialize` process (`ERROR_INVALID_HANDLE = 6` if
//!   uninitialized) and loaded module containing `BaseAddr` (`ERROR_MOD_NOT_FOUND = 126` if
//!   absent). If the module carries no `OMAP_TO_SRC` table, `*BaseOfBlock = BaseAddr` and
//!   returns `TRUE` (unless `BaseAddr == 0`, which fails with `ERROR_NOT_FOUND = 1168`).
//!   When an `OMAP_TO_SRC` table (`struct OMAP { ULONG rva; ULONG rvaTo; }` sorted ascending
//!   by `rva`) is present in the module's PE `IMAGE_DEBUG_TYPE_OMAP_TO_SRC` (type `7`) or
//!   PDB DBI optional debug header slot 3, computes `rva = BaseAddr - module.base`; if
//!   `rva < omap[0].rva`, fails with `ERROR_NOT_FOUND` without clobbering `*BaseOfBlock`;
//!   otherwise finds the greatest entry with `entry.rva <= rva` and writes
//!   `module.base + entry.rva` to `*BaseOfBlock`.
//! - `DbgHelpCreateUserDumpW` (ord `#3`, RVA `0x63a90`) & `DbgHelpCreateUserDump`
//!   (ord `#2`, RVA `0x63970`):
//!   `BOOL WINAPI DbgHelpCreateUserDump[W](LPC[W]STR FileName, PDBGHELP_CREATE_USER_DUMP_CALLBACK Callback, PVOID UserData)`.
//!   Guest-local `USERDUMP64` (`"USERDU64"`, 96-byte header) serializer driven exclusively by
//!   the caller's callback buffers and virtual guest `GetVersionExW` constants (never dumps
//!   host memory or queries host OS/registry state). When `FileName == NULL`, invokes
//!   `Callback(8 /* FileHandleCallback */, &hFile, &cbData, UserData)` and writes to the
//!   caller-owned handle without closing or deleting it; when `FileName != NULL`, creates a
//!   new guest-local file (`CREATE_NEW`), closes it on success, and closes + deletes it on
//!   failure. Invokes `Callback` in fixed order:
//!   `6` (DebugEvent, `0xb0` bytes) -> `2` (MemoryRegion, `0x30` bytes each) ->
//!   `3` (ThreadContext, `*DataLength` bytes each) -> `7` (ThreadState, `0x50` bytes each) ->
//!   `4` (Module, `0x10 + *(u32*)(data + 0x0c)` bytes each) ->
//!   `5` (MemoryData, `*DataLength` bytes each), followed by the UTF-16LE `REG_MULTI_SZ`
//!   version-info block (`DRW: OS version`, `DRW: build`, `CRASH: OS SP`, `CRASH: Hotfixes`)
//!   and finalizing the 96-byte `"USERDU64"` header at file offset 0.
//!
//! # Withheld stub row
//! - `SymSetSymWithAddr64`: absent from the SHA-256 verified Windows 7 x64 reference
//!   `dbghelp.dll` export directory and undocumented in public `DbgHelp.h` / Microsoft Learn;
//!   kept withheld as an unimplemented stub rather than inventing a speculative ABI.

use super::callbacks::callable;
use super::module_file::read_limited;
use super::paths_local::{absolute_local, join, local_component, local_directory, Unit};
use super::{
    proc_key, read_le_u16, read_le_u32, sym_table, MsfFile, SymModule, ERROR_MOD_NOT_FOUND,
};
use crate::kernel32::file::{CreateFileW, DeleteFileW, SetFilePointerEx, WriteFile};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::sysinfo::{GetVersionExW, OSVERSIONINFOEXW};
use crate::kernel32::threads::CloseHandle;
use crate::strings;
use crate::teb;
use crate::types::*;

type Result<T> = std::result::Result<T, u32>;

const ERROR_WRITE_FAULT: u32 = 29;
const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550;
const IMAGE_DIRECTORY_ENTRY_DEBUG: usize = 6;
const IMAGE_DEBUG_TYPE_CODEVIEW: u32 = 2;
const IMAGE_DEBUG_TYPE_OMAP_TO_SRC: u32 = 7;
const IMAGE_FILE_MACHINE_AMD64: u32 = 0x8664;
const MSF7_MAGIC: &[u8; 32] = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0";
const PDB_INFO_VERSION: u32 = 20000404;
const DBI_VERSION_HEADER: u32 = 19990903;
const NO_STREAM: u16 = 0xFFFF;

const MAX_IMAGE_BYTES: u64 = 64 << 20;
const MAX_OMAP_BYTES: usize = 32 << 20;
const MAX_DEBUG_DIR_BYTES: usize = 64 * 28;
const MAX_USERDUMP_RECORDS: u32 = 65_536;
const MAX_USERDUMP_RECORD_BYTES: usize = 4 << 20;
const MAX_USERDUMP_TOTAL_BYTES: usize = 32 << 20;

const USERDUMP_HEADER_SIZE: usize = 0x60;
const USERDUMP_DEBUG_EVENT_SIZE: usize = 0xB0;
const USERDUMP_MEM_REGION_SIZE: usize = 0x30;
const USERDUMP_THREAD_STATE_SIZE: usize = 0x50;
const USERDUMP_MODULE_HEADER_SIZE: usize = 0x10;

const CB_MEMORY_REGION: u32 = 2;
const CB_THREAD_CONTEXT: u32 = 3;
const CB_MODULE: u32 = 4;
const CB_MEMORY_DATA: u32 = 5;
const CB_DEBUG_EVENT: u32 = 6;
const CB_THREAD_STATE: u32 = 7;
const CB_FILE_HANDLE: u32 = 8;

const FILE_BEGIN: u32 = 0;
const FILE_CURRENT: u32 = 1;
const GENERIC_READ_WRITE: u32 = 0xC000_0000;
const CREATE_NEW: u32 = 1;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

// ---------------------------------------------------------------------------
// SymGetOmapBlockBase
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct OmapEntry {
    rva: u32,
}

fn parse_omap_entries(bytes: &[u8]) -> Result<Vec<OmapEntry>> {
    if bytes.is_empty() || bytes.len() > MAX_OMAP_BYTES || bytes.len() % 8 != 0 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let count = bytes.len() / 8;
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(count)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut prev: Option<u32> = None;
    for chunk in bytes.chunks_exact(8) {
        let rva = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if let Some(last) = prev {
            if rva <= last {
                return Err(err::ERROR_INVALID_DATA);
            }
        }
        prev = Some(rva);
        entries.push(OmapEntry { rva });
    }
    Ok(entries)
}

fn parse_pdb_omap_to_src(
    bytes: &[u8],
    expected_id: Option<([u8; 16], u32)>,
) -> Result<Option<Vec<OmapEntry>>> {
    let msf = MsfFile::parse(bytes).ok_or(err::ERROR_INVALID_DATA)?;
    let info = msf.read_stream(1).ok_or(err::ERROR_INVALID_DATA)?;
    let dbi = msf.read_stream(3).ok_or(err::ERROR_INVALID_DATA)?;
    if info.len() < 28 || dbi.len() < 64 {
        return Err(err::ERROR_INVALID_DATA);
    }
    if read_le_u32(&info, 0) != Some(PDB_INFO_VERSION)
        || read_le_u32(&dbi, 0) != Some(u32::MAX)
        || read_le_u32(&dbi, 4) != Some(DBI_VERSION_HEADER)
    {
        return Err(err::ERROR_INVALID_DATA);
    }
    if let Some((want_guid, want_age)) = expected_id {
        let age = read_le_u32(&dbi, 8).ok_or(err::ERROR_INVALID_DATA)?;
        if info[12..28] != want_guid || age != want_age {
            return Ok(None);
        }
    }
    let mut start = 64usize;
    for field in [24usize, 28, 32, 36, 40, 52] {
        let len = read_le_u32(&dbi, field).ok_or(err::ERROR_INVALID_DATA)? as usize;
        start = start.checked_add(len).ok_or(err::ERROR_INVALID_DATA)?;
    }
    let opt_len = read_le_u32(&dbi, 48).ok_or(err::ERROR_INVALID_DATA)? as usize;
    if opt_len == 0 {
        return Ok(None);
    }
    let opt_end = start.checked_add(opt_len).ok_or(err::ERROR_INVALID_DATA)?;
    let opt = dbi.get(start..opt_end).ok_or(err::ERROR_INVALID_DATA)?;
    if opt.len() % 2 != 0 {
        return Err(err::ERROR_INVALID_DATA);
    }
    // Optional debug header slot 3 is the OMAP_TO_SRC stream index.
    let Some(stream_idx) = read_le_u16(opt, 6).filter(|&i| i != 0 && i != NO_STREAM) else {
        return Ok(None);
    };
    if stream_idx < 4 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let (stream_len, _) = msf
        .streams
        .get(stream_idx as usize)
        .ok_or(err::ERROR_INVALID_DATA)?;
    if *stream_len > MAX_OMAP_BYTES {
        return Err(err::ERROR_INVALID_DATA);
    }
    let raw = msf
        .read_stream(stream_idx as usize)
        .ok_or(err::ERROR_INVALID_DATA)?;
    Ok(Some(parse_omap_entries(&raw)?))
}

struct PeHeaders {
    section_count: usize,
    sections_offset: usize,
    debug_rva: u32,
    debug_size: u32,
}

fn parse_pe_headers(bytes: &[u8]) -> Option<PeHeaders> {
    if bytes.len() < 0x40 || read_le_u16(bytes, 0) != Some(IMAGE_DOS_SIGNATURE) {
        return None;
    }
    let lfanew = i32::from_le_bytes(bytes.get(0x3C..0x40)?.try_into().ok()?);
    if lfanew <= 0 || (lfanew as usize) > 0x1000_0000 {
        return None;
    }
    let nt = lfanew as usize;
    if read_le_u32(bytes, nt) != Some(IMAGE_NT_SIGNATURE) {
        return None;
    }
    let section_count = usize::from(read_le_u16(bytes, nt + 6)?);
    let opt_size = usize::from(read_le_u16(bytes, nt + 20)?);
    let opt = nt.checked_add(24)?;
    let sections_offset = opt.checked_add(opt_size)?;
    if sections_offset > bytes.len() {
        return None;
    }
    let magic = read_le_u16(bytes, opt)?;
    let (rva_count_off, data_dir_off) = match magic {
        0x20B => (108usize, 112usize), // PE32+
        0x10B => (92usize, 96usize),   // PE32
        _ => return None,
    };
    let rva_count = read_le_u32(bytes, opt + rva_count_off)? as usize;
    if rva_count <= IMAGE_DIRECTORY_ENTRY_DEBUG {
        return Some(PeHeaders {
            section_count,
            sections_offset,
            debug_rva: 0,
            debug_size: 0,
        });
    }
    let dd_entry = opt + data_dir_off + IMAGE_DIRECTORY_ENTRY_DEBUG * 8;
    if dd_entry + 8 > sections_offset {
        return None;
    }
    let debug_rva = read_le_u32(bytes, dd_entry)?;
    let debug_size = read_le_u32(bytes, dd_entry + 4)?;
    Some(PeHeaders {
        section_count,
        sections_offset,
        debug_rva,
        debug_size,
    })
}

fn rva_to_file_slice<'a>(
    bytes: &'a [u8],
    hdr: &PeHeaders,
    rva: u32,
    size: usize,
) -> Option<&'a [u8]> {
    if rva == 0 || size == 0 {
        return None;
    }
    let rva_end = (rva as usize).checked_add(size)?;
    for i in 0..hdr.section_count {
        let sh = hdr.sections_offset.checked_add(i * 40)?;
        if sh + 40 > bytes.len() {
            return None;
        }
        let virt_size = read_le_u32(bytes, sh + 8)? as usize;
        let virt_addr = read_le_u32(bytes, sh + 12)? as usize;
        let raw_size = read_le_u32(bytes, sh + 16)? as usize;
        let raw_ptr = read_le_u32(bytes, sh + 20)? as usize;
        let span = virt_size.max(raw_size);
        let Some(sec_end) = virt_addr.checked_add(span) else {
            continue;
        };
        if (rva as usize) >= virt_addr && rva_end <= sec_end {
            let delta = (rva as usize) - virt_addr;
            if delta.checked_add(size)? > raw_size {
                return None;
            }
            let file_start = raw_ptr.checked_add(delta)?;
            let file_end = file_start.checked_add(size)?;
            return bytes.get(file_start..file_end);
        }
    }
    None
}

fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn parent_dir(path: &str) -> Option<&str> {
    let idx = path.rfind(['\\', '/'])?;
    if idx == 2 && path.as_bytes().get(1) == Some(&b':') {
        Some(&path[..=idx])
    } else if idx > 0 {
        Some(&path[..idx])
    } else {
        None
    }
}

fn extract_rsds(blob: &[u8]) -> Option<([u8; 16], u32, String)> {
    if blob.len() < 25 || &blob[..4] != b"RSDS" {
        return None;
    }
    let guid: [u8; 16] = blob[4..20].try_into().ok()?;
    let age = read_le_u32(blob, 20)?;
    let tail = &blob[24..];
    let nul = tail.iter().position(|&b| b == 0)?;
    let text = std::str::from_utf8(&tail[..nul]).ok()?;
    let leaf = basename(text);
    if leaf.is_empty() || leaf.contains(['%', ';']) || local_component(leaf).is_err() {
        return None;
    }
    Some((guid, age, leaf.to_owned()))
}

fn resolve_file_pe_omap(
    bytes: &[u8],
    image_path: &str,
    search_path: &str,
) -> Result<Option<Vec<OmapEntry>>> {
    let Some(hdr) = parse_pe_headers(bytes) else {
        return Ok(None);
    };
    if hdr.debug_rva == 0 || hdr.debug_size == 0 {
        return Ok(None);
    }
    let dir_len = hdr.debug_size as usize;
    if dir_len > MAX_DEBUG_DIR_BYTES || dir_len % 28 != 0 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let Some(dir) = rva_to_file_slice(bytes, &hdr, hdr.debug_rva, dir_len) else {
        return Err(err::ERROR_INVALID_DATA);
    };
    let mut rsds: Option<([u8; 16], u32, String)> = None;
    for entry in dir.chunks_exact(28) {
        let kind = read_le_u32(entry, 12).unwrap_or(0);
        let data_size = read_le_u32(entry, 16).unwrap_or(0) as usize;
        let raw_ptr = read_le_u32(entry, 24).unwrap_or(0) as usize;
        if kind == IMAGE_DEBUG_TYPE_OMAP_TO_SRC && data_size != 0 {
            let end = raw_ptr
                .checked_add(data_size)
                .ok_or(err::ERROR_INVALID_DATA)?;
            let slice = bytes.get(raw_ptr..end).ok_or(err::ERROR_INVALID_DATA)?;
            return Ok(Some(parse_omap_entries(slice)?));
        }
        if kind == IMAGE_DEBUG_TYPE_CODEVIEW && data_size >= 25 && rsds.is_none() {
            if let Some(end) = raw_ptr.checked_add(data_size) {
                if let Some(blob) = bytes.get(raw_ptr..end) {
                    rsds = extract_rsds(blob);
                }
            }
        }
    }
    let Some((guid, age, pdb_leaf)) = rsds else {
        return Ok(None);
    };
    let mut dirs: Vec<&str> = Vec::new();
    if let Some(parent) = parent_dir(image_path) {
        dirs.push(parent);
    }
    for dir_item in search_path.split(';').filter(|d| !d.is_empty()) {
        dirs.push(dir_item);
    }
    for dir_item in dirs {
        let candidate = join(dir_item, &pdb_leaf);
        let Ok(pdb_bytes) = read_limited(&candidate, MAX_IMAGE_BYTES) else {
            continue;
        };
        if !pdb_bytes.starts_with(MSF7_MAGIC) {
            continue;
        }
        if let Some(entries) = parse_pdb_omap_to_src(&pdb_bytes, Some((guid, age)))? {
            return Ok(Some(entries));
        }
    }
    Ok(None)
}

fn resolve_memory_pe_omap(base: u64, size: u32) -> Result<Option<Vec<OmapEntry>>> {
    let mut dos = [0u8; 0x40];
    if !crate::crash::safe_read(base, &mut dos) {
        return Ok(None);
    }
    if read_le_u16(&dos, 0) != Some(IMAGE_DOS_SIGNATURE) {
        return Ok(None);
    }
    let lfanew = i32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]);
    if lfanew <= 0 || (lfanew as usize) > 0x1000_0000 {
        return Ok(None);
    }
    let Some(nt_va) = base.checked_add(lfanew as u64) else {
        return Ok(None);
    };
    let mut nt = [0u8; 24 + 240];
    if !crate::crash::safe_read(nt_va, &mut nt[..24]) {
        return Ok(None);
    }
    if read_le_u32(&nt, 0) != Some(IMAGE_NT_SIGNATURE) {
        return Ok(None);
    }
    let opt_size = usize::from(read_le_u16(&nt, 20).unwrap_or(0));
    if opt_size < 160 || opt_size > 240 {
        return Ok(None);
    }
    if !crate::crash::safe_read(nt_va + 24, &mut nt[24..24 + opt_size]) {
        return Ok(None);
    }
    let opt = &nt[24..24 + opt_size];
    let magic = read_le_u16(opt, 0).unwrap_or(0);
    let (rva_count_off, data_dir_off) = match magic {
        0x20B => (108usize, 112usize),
        0x10B => (92usize, 96usize),
        _ => return Ok(None),
    };
    let Some(rva_count) = read_le_u32(opt, rva_count_off).map(|n| n as usize) else {
        return Ok(None);
    };
    if rva_count <= IMAGE_DIRECTORY_ENTRY_DEBUG {
        return Ok(None);
    }
    let dd_off = data_dir_off + IMAGE_DIRECTORY_ENTRY_DEBUG * 8;
    if dd_off + 8 > opt_size {
        return Ok(None);
    }
    let debug_rva = read_le_u32(opt, dd_off).unwrap_or(0);
    let debug_size = read_le_u32(opt, dd_off + 4).unwrap_or(0) as usize;
    if debug_rva == 0 || debug_size == 0 {
        return Ok(None);
    }
    let img_limit = if size != 0 {
        size as u64
    } else {
        u64::from(read_le_u32(opt, 56).unwrap_or(0))
    };
    if debug_size > MAX_DEBUG_DIR_BYTES
        || debug_size % 28 != 0
        || u64::from(debug_rva)
            .checked_add(debug_size as u64)
            .is_none_or(|end| img_limit != 0 && end > img_limit)
    {
        return Err(err::ERROR_INVALID_DATA);
    }
    let Some(dir_va) = base.checked_add(u64::from(debug_rva)) else {
        return Err(err::ERROR_INVALID_DATA);
    };
    let mut dir = vec![0u8; debug_size];
    if !crate::crash::safe_read(dir_va, &mut dir) {
        return Err(err::ERROR_INVALID_DATA);
    }
    for entry in dir.chunks_exact(28) {
        let kind = read_le_u32(entry, 12).unwrap_or(0);
        let data_size = read_le_u32(entry, 16).unwrap_or(0) as usize;
        let data_rva = read_le_u32(entry, 20).unwrap_or(0);
        if kind == IMAGE_DEBUG_TYPE_OMAP_TO_SRC && data_size != 0 {
            if data_rva == 0
                || data_size > MAX_OMAP_BYTES
                || data_size % 8 != 0
                || u64::from(data_rva)
                    .checked_add(data_size as u64)
                    .is_none_or(|end| img_limit != 0 && end > img_limit)
            {
                return Err(err::ERROR_INVALID_DATA);
            }
            let Some(data_va) = base.checked_add(u64::from(data_rva)) else {
                return Err(err::ERROR_INVALID_DATA);
            };
            let mut raw = Vec::new();
            raw.try_reserve_exact(data_size)
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            raw.resize(data_size, 0);
            if !crate::crash::safe_read(data_va, &mut raw) {
                return Err(err::ERROR_INVALID_DATA);
            }
            return Ok(Some(parse_omap_entries(&raw)?));
        }
    }
    Ok(None)
}

fn load_module_omap(
    module: &SymModule,
    search_path: &str,
    is_virtual: bool,
    is_offline: bool,
) -> Result<Option<Vec<OmapEntry>>> {
    if is_virtual {
        return Ok(None);
    }
    if !module.image_name.is_empty() {
        if let Ok(bytes) = read_limited(&module.image_name, MAX_IMAGE_BYTES) {
            if bytes.starts_with(MSF7_MAGIC) {
                return parse_pdb_omap_to_src(&bytes, None);
            }
            return resolve_file_pe_omap(&bytes, &module.image_name, search_path);
        }
    }
    if !is_offline && module.base != 0 {
        return resolve_memory_pe_omap(module.base, module.size);
    }
    Ok(None)
}

fn lookup_omap_block_base(
    module: &SymModule,
    addr: u64,
    omap: Option<&[OmapEntry]>,
) -> Result<u64> {
    let Some(entries) = omap else {
        return if addr != 0 {
            Ok(addr)
        } else {
            Err(err::ERROR_NOT_FOUND)
        };
    };
    let delta = addr.checked_sub(module.base).ok_or(err::ERROR_NOT_FOUND)?;
    let rva = u32::try_from(delta).map_err(|_| err::ERROR_NOT_FOUND)?;
    let pos = entries.partition_point(|e| e.rva <= rva);
    if pos == 0 {
        return Err(err::ERROR_NOT_FOUND);
    }
    let block_rva = entries[pos - 1].rva;
    let block_base = module
        .base
        .checked_add(u64::from(block_rva))
        .ok_or(err::ERROR_NOT_FOUND)?;
    if block_base == 0 {
        return Err(err::ERROR_NOT_FOUND);
    }
    Ok(block_base)
}

/// `BOOL IMAGEAPI SymGetOmapBlockBase(HANDLE hProcess, DWORD64 BaseAddr, PDWORD64 BaseOfBlock)`.
pub unsafe extern "win64" fn SymGetOmapBlockBase(
    process: HANDLE,
    addr: u64,
    base_of_block: *mut u64,
) -> BOOL {
    if base_of_block.is_null() || inaccessible(base_of_block as usize, 8, true).is_some() {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let snapshot = {
        let sessions = sym_table().lock().unwrap();
        let Some(state) = sessions.get(&proc_key(process)) else {
            teb::set_last_error(err::ERROR_INVALID_HANDLE);
            return FALSE;
        };
        let Some(module) = state.modules.iter().find(|m| m.contains(addr)).cloned() else {
            teb::set_last_error(ERROR_MOD_NOT_FOUND);
            return FALSE;
        };
        let search_path = state.search_path.clone();
        let is_virtual = state
            .records
            .get(&module.base)
            .is_some_and(|store| store.is_virtual());
        let is_offline = state
            .records
            .get(&module.base)
            .is_some_and(|store| store.offline());
        (module, search_path, is_virtual, is_offline)
    };
    let (module, search_path, is_virtual, is_offline) = snapshot;
    let omap = match load_module_omap(&module, &search_path, is_virtual, is_offline) {
        Ok(entries) => entries,
        Err(error) => {
            teb::set_last_error(error);
            return FALSE;
        }
    };
    match lookup_omap_block_base(&module, addr, omap.as_deref()) {
        Ok(block_base) => {
            std::ptr::write_unaligned(base_of_block, block_base);
            TRUE
        }
        Err(error) => {
            teb::set_last_error(error);
            FALSE
        }
    }
}

// ---------------------------------------------------------------------------
// DbgHelpCreateUserDump / DbgHelpCreateUserDumpW
// ---------------------------------------------------------------------------

#[derive(Default)]
struct UserDumpHeader64 {
    major_version: u32,
    minor_version: u32,
    thread_count: u32,
    module_count: u32,
    memory_region_count: u32,
    thread_offset: u64,
    module_offset: u64,
    data_offset: u64,
    memory_region_offset: u64,
    debug_event_offset: u64,
    thread_state_offset: u64,
    version_info_offset: u64,
}

impl UserDumpHeader64 {
    fn encode(&self) -> [u8; USERDUMP_HEADER_SIZE] {
        let mut out = [0u8; USERDUMP_HEADER_SIZE];
        out[0x00..0x04].copy_from_slice(b"USER");
        out[0x04..0x08].copy_from_slice(b"DU64");
        out[0x08..0x0C].copy_from_slice(&self.major_version.to_le_bytes());
        out[0x0C..0x10].copy_from_slice(&self.minor_version.to_le_bytes());
        out[0x10..0x14].copy_from_slice(&IMAGE_FILE_MACHINE_AMD64.to_le_bytes());
        out[0x14..0x18].copy_from_slice(&self.thread_count.to_le_bytes());
        out[0x18..0x1C].copy_from_slice(&self.module_count.to_le_bytes());
        out[0x1C..0x20].copy_from_slice(&self.memory_region_count.to_le_bytes());
        out[0x20..0x28].copy_from_slice(&self.thread_offset.to_le_bytes());
        out[0x28..0x30].copy_from_slice(&self.module_offset.to_le_bytes());
        out[0x30..0x38].copy_from_slice(&self.data_offset.to_le_bytes());
        out[0x38..0x40].copy_from_slice(&self.memory_region_offset.to_le_bytes());
        out[0x40..0x48].copy_from_slice(&self.debug_event_offset.to_le_bytes());
        out[0x48..0x50].copy_from_slice(&self.thread_state_offset.to_le_bytes());
        out[0x50..0x58].copy_from_slice(&self.version_info_offset.to_le_bytes());
        out
    }
}

unsafe fn write_all_checked(h_file: HANDLE, data: &[u8], total_written: &mut usize) -> Result<()> {
    *total_written = total_written
        .checked_add(data.len())
        .filter(|&n| n <= MAX_USERDUMP_TOTAL_BYTES)
        .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut offset = 0usize;
    while offset < data.len() {
        let chunk = (data.len() - offset).min(u32::MAX as usize) as u32;
        let mut written = 0u32;
        if WriteFile(
            h_file,
            data.as_ptr().add(offset).cast(),
            chunk,
            &mut written,
            std::ptr::null_mut(),
        ) == FALSE
        {
            let code = teb::last_error();
            return Err(if code != 0 { code } else { ERROR_WRITE_FAULT });
        }
        if written != chunk {
            return Err(ERROR_WRITE_FAULT);
        }
        offset += written as usize;
    }
    Ok(())
}

unsafe fn file_position(h_file: HANDLE) -> Result<u64> {
    let mut pos = 0i64;
    if SetFilePointerEx(h_file, 0, &mut pos, FILE_CURRENT) == FALSE || pos < 0 {
        let code = teb::last_error();
        return Err(if code != 0 {
            code
        } else {
            err::ERROR_INVALID_HANDLE
        });
    }
    Ok(pos as u64)
}

unsafe fn seek_to_begin(h_file: HANDLE) -> Result<()> {
    let mut pos = 0i64;
    if SetFilePointerEx(h_file, 0, &mut pos, FILE_BEGIN) == FALSE {
        let code = teb::last_error();
        return Err(if code != 0 {
            code
        } else {
            err::ERROR_INVALID_HANDLE
        });
    }
    Ok(())
}

unsafe fn copy_guest_bytes(ptr: usize, len: usize) -> Result<Vec<u8>> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if ptr == 0 || len > MAX_USERDUMP_RECORD_BYTES || inaccessible(ptr, len, false).is_some() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(len)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    buf.resize(len, 0);
    std::ptr::copy_nonoverlapping(ptr as *const u8, buf.as_mut_ptr(), len);
    Ok(buf)
}

unsafe fn invoke_user_dump_callback(
    callback: LPCVOID,
    data_type: u32,
    data_slot: &mut usize,
    len_slot: &mut u32,
    user_data: LPVOID,
) -> Result<bool> {
    if !callable(callback) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let ret = crate::call_guest8(
        callback as usize,
        u64::from(data_type),
        std::ptr::addr_of_mut!(*data_slot) as u64,
        std::ptr::addr_of_mut!(*len_slot) as u64,
        user_data as u64,
        0,
        0,
        0,
        0,
    ) as BOOL;
    Ok(ret != FALSE)
}

fn build_guest_version_block(osvi: &OSVERSIONINFOEXW) -> Vec<u8> {
    let csd_len = osvi
        .szCSDVersion
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(osvi.szCSDVersion.len());
    let csd = String::from_utf16_lossy(&osvi.szCSDVersion[..csd_len]);
    let sp_value = if csd.is_empty() { "none" } else { csd.as_str() };
    let os_ver = format!("{}.{}", osvi.dwMajorVersion, osvi.dwMinorVersion);
    let build = osvi.dwBuildNumber.to_string();
    let entries = [
        "DRW: OS version",
        os_ver.as_str(),
        "DRW: build",
        build.as_str(),
        "CRASH: OS SP",
        sp_value,
        "CRASH: Hotfixes",
        "none",
    ];
    let mut units: Vec<u16> = Vec::new();
    for item in entries {
        units.extend(item.encode_utf16());
        units.push(0);
    }
    units.push(0);
    let mut bytes = Vec::with_capacity(units.len() * 2);
    for u in units {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    bytes
}

unsafe fn open_guest_dump_file(raw_name: &str) -> Result<(HANDLE, Vec<u16>)> {
    let full = absolute_local(raw_name)?;
    let split = full.rfind('\\').ok_or(err::ERROR_PATH_NOT_FOUND)?;
    let parent = if split == 2 {
        &full[..=split]
    } else {
        &full[..split]
    };
    let leaf = &full[split + 1..];
    if leaf.is_empty() {
        return Err(err::ERROR_INVALID_NAME);
    }
    let parent_host = local_directory(parent)?;
    if let Ok(meta) = std::fs::symlink_metadata(parent_host.join(leaf)) {
        if meta.is_symlink() || meta.is_dir() {
            return Err(err::ERROR_ACCESS_DENIED);
        }
    }
    let wide = strings::to_wide_z(&full);
    let h = CreateFileW(
        wide.as_ptr(),
        GENERIC_READ_WRITE,
        0,
        std::ptr::null_mut(),
        CREATE_NEW,
        FILE_ATTRIBUTE_NORMAL,
        std::ptr::null_mut(),
    );
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        let code = teb::last_error();
        return Err(if code != 0 {
            code
        } else {
            err::ERROR_ACCESS_DENIED
        });
    }
    Ok((h, wide))
}

unsafe fn write_user_dump_body(h_file: HANDLE, callback: LPCVOID, user_data: LPVOID) -> Result<()> {
    let mut total_written = 0usize;
    let mut hdr = UserDumpHeader64::default();

    // 1. Reserve the 96-byte header at the current file position.
    let placeholder = [0u8; USERDUMP_HEADER_SIZE];
    write_all_checked(h_file, &placeholder, &mut total_written)?;

    // 2. DebugEventCallback (6): single 0xB0-byte DEBUG_EVENT payload.
    hdr.debug_event_offset = file_position(h_file)?;
    let mut p_data = 0usize;
    let mut cb_len = 0u32;
    let _ = invoke_user_dump_callback(
        callback,
        CB_DEBUG_EVENT,
        &mut p_data,
        &mut cb_len,
        user_data,
    )?;
    let debug_event = copy_guest_bytes(p_data, USERDUMP_DEBUG_EVENT_SIZE)?;
    write_all_checked(h_file, &debug_event, &mut total_written)?;

    // 3. MemoryCallback (2): repeated 0x30-byte MEMORY_BASIC_INFORMATION64 descriptors.
    hdr.memory_region_offset = file_position(h_file)?;
    loop {
        p_data = 0;
        cb_len = 0;
        if !invoke_user_dump_callback(
            callback,
            CB_MEMORY_REGION,
            &mut p_data,
            &mut cb_len,
            user_data,
        )? {
            break;
        }
        hdr.memory_region_count = hdr
            .memory_region_count
            .checked_add(1)
            .filter(|&n| n <= MAX_USERDUMP_RECORDS)
            .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        let region = copy_guest_bytes(p_data, USERDUMP_MEM_REGION_SIZE)?;
        write_all_checked(h_file, &region, &mut total_written)?;
    }

    // 4. ThreadContextCallback (3): repeated caller-sized CONTEXT payloads.
    hdr.thread_offset = file_position(h_file)?;
    loop {
        p_data = 0;
        cb_len = 0;
        if !invoke_user_dump_callback(
            callback,
            CB_THREAD_CONTEXT,
            &mut p_data,
            &mut cb_len,
            user_data,
        )? {
            break;
        }
        let ctx = copy_guest_bytes(p_data, cb_len as usize)?;
        write_all_checked(h_file, &ctx, &mut total_written)?;
        hdr.thread_count = hdr
            .thread_count
            .checked_add(1)
            .filter(|&n| n <= MAX_USERDUMP_RECORDS)
            .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    }

    // 5. ThreadStateCallback (7): repeated 0x50-byte CRASH_THREAD64 records.
    hdr.thread_state_offset = file_position(h_file)?;
    loop {
        p_data = 0;
        cb_len = 0;
        if !invoke_user_dump_callback(
            callback,
            CB_THREAD_STATE,
            &mut p_data,
            &mut cb_len,
            user_data,
        )? {
            break;
        }
        let state = copy_guest_bytes(p_data, USERDUMP_THREAD_STATE_SIZE)?;
        write_all_checked(h_file, &state, &mut total_written)?;
    }

    // 6. ModuleCallback (4): repeated CRASH_MODULE64 records (0x10 + ImageNameLength bytes).
    hdr.module_offset = file_position(h_file)?;
    loop {
        p_data = 0;
        cb_len = 0;
        if !invoke_user_dump_callback(callback, CB_MODULE, &mut p_data, &mut cb_len, user_data)? {
            break;
        }
        let mod_hdr = copy_guest_bytes(p_data, USERDUMP_MODULE_HEADER_SIZE)?;
        let name_len = read_le_u32(&mod_hdr, 0x0C).ok_or(err::ERROR_INVALID_DATA)? as usize;
        let mod_total = USERDUMP_MODULE_HEADER_SIZE
            .checked_add(name_len)
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        let mod_rec = copy_guest_bytes(p_data, mod_total)?;
        write_all_checked(h_file, &mod_rec, &mut total_written)?;
        hdr.module_count = hdr
            .module_count
            .checked_add(1)
            .filter(|&n| n <= MAX_USERDUMP_RECORDS)
            .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    }

    // 7. MemoryDataCallback (5): repeated caller-sized memory payloads.
    hdr.data_offset = file_position(h_file)?;
    loop {
        p_data = 0;
        cb_len = 0;
        if !invoke_user_dump_callback(
            callback,
            CB_MEMORY_DATA,
            &mut p_data,
            &mut cb_len,
            user_data,
        )? {
            break;
        }
        let chunk = copy_guest_bytes(p_data, cb_len as usize)?;
        write_all_checked(h_file, &chunk, &mut total_written)?;
    }

    // 8. Guest virtual Windows version multi-string block (never queries host OS/registry).
    hdr.version_info_offset = file_position(h_file)?;
    let mut osvi: OSVERSIONINFOEXW = std::mem::zeroed();
    osvi.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOEXW>() as u32;
    if GetVersionExW(&mut osvi) == FALSE {
        let code = teb::last_error();
        return Err(if code != 0 {
            code
        } else {
            err::ERROR_GEN_FAILURE
        });
    }
    let version_block = build_guest_version_block(&osvi);
    write_all_checked(h_file, &version_block, &mut total_written)?;

    // 9. Finalize the 96-byte USERMODE_CRASHDUMP_HEADER64 at file offset 0.
    hdr.major_version = osvi.dwMajorVersion;
    hdr.minor_version = (osvi.dwBuildNumber << 16) | (osvi.dwMinorVersion & 0xFFFF);
    seek_to_begin(h_file)?;
    let finalized = hdr.encode();
    let mut header_written = 0usize;
    write_all_checked(h_file, &finalized, &mut header_written)?;
    Ok(())
}

unsafe fn create_user_dump<T: Unit>(
    file_name: *const T,
    callback: LPCVOID,
    user_data: LPVOID,
) -> BOOL {
    if !callable(callback) {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let (h_file, owned_path) = if file_name.is_null() {
        let mut handle_slot = INVALID_HANDLE_VALUE as usize;
        let mut cb_len = 0u32;
        if let Err(error) = invoke_user_dump_callback(
            callback,
            CB_FILE_HANDLE,
            &mut handle_slot,
            &mut cb_len,
            user_data,
        ) {
            teb::set_last_error(error);
            return FALSE;
        }
        let h = handle_slot as HANDLE;
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            teb::set_last_error(err::ERROR_INVALID_HANDLE);
            return FALSE;
        }
        (h, None)
    } else {
        let name = match T::input(file_name) {
            Ok(text) => text,
            Err(error) => {
                teb::set_last_error(error);
                return FALSE;
            }
        };
        match open_guest_dump_file(&name) {
            Ok((h, wide)) => (h, Some(wide)),
            Err(error) => {
                teb::set_last_error(error);
                return FALSE;
            }
        }
    };

    match write_user_dump_body(h_file, callback, user_data) {
        Ok(()) => {
            if owned_path.is_some() {
                CloseHandle(h_file);
            }
            TRUE
        }
        Err(error) => {
            if let Some(wide) = owned_path {
                CloseHandle(h_file);
                DeleteFileW(wide.as_ptr());
            }
            teb::set_last_error(error);
            FALSE
        }
    }
}

/// `BOOL IMAGEAPI DbgHelpCreateUserDump(LPCSTR FileName, PDBGHELP_CREATE_USER_DUMP_CALLBACK Callback, PVOID UserData)`.
pub unsafe extern "win64" fn DbgHelpCreateUserDump(
    file_name: LPCSTR,
    callback: LPCVOID,
    user_data: LPVOID,
) -> BOOL {
    create_user_dump(file_name, callback, user_data)
}

/// `BOOL IMAGEAPI DbgHelpCreateUserDumpW(LPCWSTR FileName, PDBGHELP_CREATE_USER_DUMP_CALLBACK Callback, PVOID UserData)`.
pub unsafe extern "win64" fn DbgHelpCreateUserDumpW(
    file_name: LPCWSTR,
    callback: LPCVOID,
    user_data: LPVOID,
) -> BOOL {
    create_user_dump(file_name, callback, user_data)
}

#[cfg(test)]
mod tests {
    use super::super::{SymCleanup, SymInitialize, SymLoadModule64, SymLoadModuleExW};
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use std::fs;
    use std::path::PathBuf;
    use std::ptr::{addr_of_mut, null, null_mut};
    use std::sync::atomic::{AtomicU64, Ordering};

    const MOUNT_ROOT: &str = r"M:\DbgRetail51";
    const SLMFLAG_VIRTUAL: u32 = 0x0000_0001;
    const SLMFLAG_NO_SYMBOLS: u32 = 0x0000_0004;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_READONLY: u32 = 0x02;

    static NEXT_MOUNT_ID: AtomicU64 = AtomicU64::new(1);

    struct IsolatedMount {
        base: PathBuf,
        _guard: crate::path::tests::ScopedMountGuard,
    }

    impl IsolatedMount {
        fn new() -> Self {
            let seq = NEXT_MOUNT_ID.fetch_add(1, Ordering::Relaxed);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let base = std::env::temp_dir().join(format!(
                "pf_dbg_retail51_{}_{}_{}",
                std::process::id(),
                seq,
                stamp
            ));
            fs::create_dir_all(&base).unwrap();
            let _guard = crate::path::tests::scoped_mount_for_test(MOUNT_ROOT, &base);
            Self { base, _guard }
        }

        fn write(&self, rel: &str, data: &[u8]) {
            let full = self.base.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(full, data).unwrap();
        }
    }

    impl Drop for IsolatedMount {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    struct SymSession(Box<u8>);
    impl SymSession {
        unsafe fn new(search: &str) -> Self {
            let s = Self(Box::new(0));
            let search_a = u8::encode(search);
            assert_eq!(SymInitialize(s.handle(), search_a.as_ptr(), FALSE), TRUE);
            s
        }

        fn handle(&self) -> HANDLE {
            std::ptr::from_ref(&*self.0).cast_mut().cast()
        }
    }

    impl Drop for SymSession {
        fn drop(&mut self) {
            unsafe {
                SymCleanup(self.handle());
            }
        }
    }

    fn put_u16(buf: &mut [u8], at: usize, v: u16) {
        buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }

    fn put_u32(buf: &mut [u8], at: usize, v: u32) {
        buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn put_u64(buf: &mut [u8], at: usize, v: u64) {
        buf[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }

    fn build_pe_with_omap(
        omap: Option<&[(u32, u32)]>,
        rsds: Option<([u8; 16], u32, &str)>,
    ) -> Vec<u8> {
        let mut b = vec![0u8; 0x800];
        b[..2].copy_from_slice(b"MZ");
        put_u32(&mut b, 0x3C, 0x80);
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        put_u16(&mut b, 0x84, 0x8664); // AMD64
        put_u16(&mut b, 0x86, 1); // 1 section
        put_u16(&mut b, 0x94, 0x00F0); // SizeOfOptionalHeader
        put_u16(&mut b, 0x96, 0x2022); // DLL | EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE

        let opt = 0x98;
        put_u16(&mut b, opt, 0x020B); // PE32+
        put_u64(&mut b, opt + 24, 0x1_8400_0000);
        put_u32(&mut b, opt + 32, 0x1000); // SectionAlignment
        put_u32(&mut b, opt + 36, 0x0200); // FileAlignment
        put_u32(&mut b, opt + 56, 0x2000); // SizeOfImage
        put_u32(&mut b, opt + 60, 0x0200); // SizeOfHeaders
        put_u32(&mut b, opt + 108, 16); // NumberOfRvaAndSizes

        let sec = opt + 240;
        b[sec..sec + 6].copy_from_slice(b".rdata");
        put_u32(&mut b, sec + 8, 0x600); // VirtualSize
        put_u32(&mut b, sec + 12, 0x1000); // VirtualAddress
        put_u32(&mut b, sec + 16, 0x600); // SizeOfRawData
        put_u32(&mut b, sec + 20, 0x200); // PointerToRawData
        put_u32(&mut b, sec + 36, 0x4000_0040);

        let mut dir_count = 0usize;
        let dir_raw = 0x200usize;
        let dir_rva = 0x1000u32;
        let mut payload_raw = 0x300usize;
        let mut payload_rva = 0x1100u32;

        if let Some(entries) = omap {
            let entry_off = dir_raw + dir_count * 28;
            let sz = (entries.len() * 8) as u32;
            put_u32(&mut b, entry_off + 12, IMAGE_DEBUG_TYPE_OMAP_TO_SRC);
            put_u32(&mut b, entry_off + 16, sz);
            put_u32(&mut b, entry_off + 20, payload_rva);
            put_u32(&mut b, entry_off + 24, payload_raw as u32);
            for (i, &(rva, to)) in entries.iter().enumerate() {
                put_u32(&mut b, payload_raw + i * 8, rva);
                put_u32(&mut b, payload_raw + i * 8 + 4, to);
            }
            payload_raw += sz as usize;
            payload_rva += sz;
            dir_count += 1;
        }
        if let Some((guid, age, pdb_name)) = rsds {
            let entry_off = dir_raw + dir_count * 28;
            let sz = (24 + pdb_name.len() + 1) as u32;
            put_u32(&mut b, entry_off + 12, IMAGE_DEBUG_TYPE_CODEVIEW);
            put_u32(&mut b, entry_off + 16, sz);
            put_u32(&mut b, entry_off + 20, payload_rva);
            put_u32(&mut b, entry_off + 24, payload_raw as u32);
            b[payload_raw..payload_raw + 4].copy_from_slice(b"RSDS");
            b[payload_raw + 4..payload_raw + 20].copy_from_slice(&guid);
            put_u32(&mut b, payload_raw + 20, age);
            b[payload_raw + 24..payload_raw + 24 + pdb_name.len()]
                .copy_from_slice(pdb_name.as_bytes());
            b[payload_raw + 24 + pdb_name.len()] = 0;
            dir_count += 1;
        }
        if dir_count != 0 {
            put_u32(&mut b, opt + 112 + IMAGE_DIRECTORY_ENTRY_DEBUG * 8, dir_rva);
            put_u32(
                &mut b,
                opt + 112 + IMAGE_DIRECTORY_ENTRY_DEBUG * 8 + 4,
                (dir_count * 28) as u32,
            );
        }
        b
    }

    fn build_pdb_with_omap(guid: [u8; 16], age: u32, omap_to: &[(u32, u32)]) -> Vec<u8> {
        const BLK: usize = 512;
        const NUM_BLKS: usize = 10;
        let mut b = vec![0u8; NUM_BLKS * BLK];
        b[..32].copy_from_slice(MSF7_MAGIC);
        put_u32(&mut b, 32, BLK as u32);
        put_u32(&mut b, 36, 1); // free block map
        put_u32(&mut b, 40, NUM_BLKS as u32);
        let dir_words: [u32; 16] = [
            8,                          // 8 streams (0..7)
            0,                          // stream 0: empty
            28,                         // stream 1: PDB Info (block 4)
            0,                          // stream 2: TPI empty
            86,                         // stream 3: DBI (block 5)
            (omap_to.len() * 8) as u32, // stream 4: OMAP_TO_SRC (block 6)
            16,                         // stream 5: OMAP_FROM_SRC (block 7)
            40,                         // stream 6: sections (block 8)
            40,                         // stream 7: orig sections (block 9)
            4,                          // stream 1 block
            5,                          // stream 3 block
            6,                          // stream 4 block
            7,                          // stream 5 block
            8,                          // stream 6 block
            9,                          // stream 7 block
            0,                          // padding (unused)
        ];
        let dir_bytes = 15 * 4;
        put_u32(&mut b, 44, dir_bytes as u32);
        put_u32(&mut b, 52, 2); // block map at block 2
        put_u32(&mut b, 2 * BLK, 3); // directory at block 3
        for (i, &w) in dir_words[..15].iter().enumerate() {
            put_u32(&mut b, 3 * BLK + i * 4, w);
        }

        // Stream 1: PDB Info (block 4)
        let info = 4 * BLK;
        put_u32(&mut b, info, PDB_INFO_VERSION);
        put_u32(&mut b, info + 4, 0x1122_3344);
        put_u32(&mut b, info + 8, age);
        b[info + 12..info + 28].copy_from_slice(&guid);

        // Stream 3: DBI (block 5)
        let dbi = 5 * BLK;
        put_u32(&mut b, dbi, u32::MAX);
        put_u32(&mut b, dbi + 4, DBI_VERSION_HEADER);
        put_u32(&mut b, dbi + 8, age);
        put_u16(&mut b, dbi + 12, NO_STREAM);
        put_u16(&mut b, dbi + 16, NO_STREAM);
        put_u16(&mut b, dbi + 20, NO_STREAM);
        put_u32(&mut b, dbi + 48, 22); // optional debug header (11 slots)
        put_u16(&mut b, dbi + 58, 0x8664);
        b[dbi + 64..dbi + 86].fill(0xFF);
        put_u16(&mut b, dbi + 64 + 3 * 2, 4); // OMAP_TO_SRC
        put_u16(&mut b, dbi + 64 + 4 * 2, 5); // OMAP_FROM_SRC
        put_u16(&mut b, dbi + 64 + 5 * 2, 6); // sections
        put_u16(&mut b, dbi + 64 + 10 * 2, 7); // orig sections

        // Stream 4: OMAP_TO_SRC (block 6)
        let to_off = 6 * BLK;
        for (i, &(rva, to)) in omap_to.iter().enumerate() {
            put_u32(&mut b, to_off + i * 8, rva);
            put_u32(&mut b, to_off + i * 8 + 4, to);
        }

        // Stream 5: OMAP_FROM_SRC (block 7)
        let from_off = 7 * BLK;
        put_u32(&mut b, from_off, 0x6200);
        put_u32(&mut b, from_off + 4, 0x1100);
        put_u32(&mut b, from_off + 8, 0x6300);
        put_u32(&mut b, from_off + 12, 0);

        // Stream 6 & 7: section headers (blocks 8 & 9)
        put_u32(&mut b, 8 * BLK + 8, 0x1000);
        put_u32(&mut b, 8 * BLK + 12, 0x1000);
        put_u32(&mut b, 9 * BLK + 8, 0x1000);
        put_u32(&mut b, 9 * BLK + 12, 0x6000);
        b
    }

    #[test]
    fn sym_get_omap_block_base_resolves_pe_pdb_virtual_and_unaligned_outputs() {
        let mount = IsolatedMount::new();
        let omap_entries = [(0x1100, 0x6200), (0x1150, 0), (0x1440, 0x6250), (0x14F0, 0)];
        let guid = [0x51u8; 16];
        mount.write(
            "pe_omap.dll",
            &build_pe_with_omap(Some(&omap_entries), None),
        );
        mount.write("direct.pdb", &build_pdb_with_omap(guid, 7, &omap_entries));
        mount.write(
            "pe_via_pdb.dll",
            &build_pe_with_omap(None, Some((guid, 7, "direct.pdb"))),
        );
        mount.write("plain.dll", &build_pe_with_omap(None, None));

        unsafe {
            let session = SymSession::new(MOUNT_ROOT);
            let proc = session.handle();

            // 1. Disk PE with PE-level IMAGE_DEBUG_TYPE_OMAP_TO_SRC
            let pe_path = strings::to_wide_z(r"M:\DbgRetail51\pe_omap.dll");
            let pe_base = SymLoadModuleExW(
                proc,
                null_mut(),
                pe_path.as_ptr(),
                null(),
                0x1_8400_0000,
                0,
                null_mut(),
                0,
            );
            assert_eq!(pe_base, 0x1_8400_0000);

            // Odd-aligned output buffer with guard bytes
            let mut raw = [0xA5u8; 10];
            let odd_out = raw.as_mut_ptr().add(1).cast::<u64>();
            odd_out.write_unaligned(0xDEAD_BEEF_DEAD_BEEFu64);

            // Address before first OMAP entry -> ERROR_NOT_FOUND without clobbering output
            assert_eq!(SymGetOmapBlockBase(proc, pe_base + 0x10FF, odd_out), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);
            assert_eq!(odd_out.read_unaligned(), 0xDEAD_BEEF_DEAD_BEEFu64);
            assert_eq!((raw[0], raw[9]), (0xA5, 0xA5));

            // Exact & interior block queries
            for &(query_rva, expect_rva) in &[
                (0x1100u64, 0x1100u64),
                (0x1137, 0x1100),
                (0x1150, 0x1150),
                (0x1300, 0x1150),
                (0x1440, 0x1440),
                (0x1488, 0x1440),
                (0x14F0, 0x14F0),
                (0x15FF, 0x14F0),
            ] {
                assert_eq!(
                    SymGetOmapBlockBase(proc, pe_base + query_rva, odd_out),
                    TRUE
                );
                assert_eq!(odd_out.read_unaligned(), pe_base + expect_rva);
                assert_eq!((raw[0], raw[9]), (0xA5, 0xA5));
            }

            // 2. Direct PDB module with DBI OMAP_TO_SRC
            let pdb_path = strings::to_wide_z(r"M:\DbgRetail51\direct.pdb");
            let pdb_base = SymLoadModuleExW(
                proc,
                null_mut(),
                pdb_path.as_ptr(),
                null(),
                0x1_8500_0000,
                0x2000,
                null_mut(),
                SLMFLAG_NO_SYMBOLS,
            );
            assert_eq!(pdb_base, 0x1_8500_0000);
            assert_eq!(SymGetOmapBlockBase(proc, pdb_base + 0x1455, odd_out), TRUE);
            assert_eq!(odd_out.read_unaligned(), pdb_base + 0x1440);
            assert_eq!(SymGetOmapBlockBase(proc, pdb_base + 0x1000, odd_out), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            // 3. PE referencing external PDB with DBI OMAP_TO_SRC via RSDS
            let via_path = strings::to_wide_z(r"M:\DbgRetail51\pe_via_pdb.dll");
            let via_base = SymLoadModuleExW(
                proc,
                null_mut(),
                via_path.as_ptr(),
                null(),
                0x1_8600_0000,
                0,
                null_mut(),
                0,
            );
            assert_eq!(via_base, 0x1_8600_0000);
            assert_eq!(SymGetOmapBlockBase(proc, via_base + 0x1122, odd_out), TRUE);
            assert_eq!(odd_out.read_unaligned(), via_base + 0x1100);

            // 4. Plain PE (no OMAP) and virtual module -> identity (*BaseOfBlock = addr)
            let plain_path = strings::to_wide_z(r"M:\DbgRetail51\plain.dll");
            let plain_base = SymLoadModuleExW(
                proc,
                null_mut(),
                plain_path.as_ptr(),
                null(),
                0x1_8700_0000,
                0,
                null_mut(),
                0,
            );
            assert_eq!(plain_base, 0x1_8700_0000);
            assert_eq!(
                SymGetOmapBlockBase(proc, plain_base + 0x1234, odd_out),
                TRUE
            );
            assert_eq!(odd_out.read_unaligned(), plain_base + 0x1234);

            let vmod_name = strings::to_wide_z("virt51");
            let virt_base = SymLoadModuleExW(
                proc,
                null_mut(),
                vmod_name.as_ptr(),
                null(),
                0x1_8800_0000,
                0x1000,
                null_mut(),
                SLMFLAG_VIRTUAL,
            );
            assert_eq!(virt_base, 0x1_8800_0000);
            assert_eq!(SymGetOmapBlockBase(proc, virt_base + 0x456, odd_out), TRUE);
            assert_eq!(odd_out.read_unaligned(), virt_base + 0x456);

            // 5. Negative cases: uninitialized process, unknown module, NULL/readonly output
            assert_eq!(
                SymGetOmapBlockBase(0xDEAD as HANDLE, pe_base + 0x1100, odd_out),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(SymGetOmapBlockBase(proc, 0x9_0000_1000, odd_out), FALSE);
            assert_eq!(teb::last_error(), ERROR_MOD_NOT_FOUND);
            assert_eq!(
                SymGetOmapBlockBase(proc, pe_base + 0x1100, null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let ro = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro.is_null());
            let mut old = 0u32;
            assert_eq!(VirtualProtect(ro, 4096, PAGE_READONLY, &mut old), TRUE);
            assert_eq!(
                SymGetOmapBlockBase(proc, pe_base + 0x1100, ro.cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(ro, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn sym_get_omap_block_base_resolves_in_memory_pe_and_rejects_corrupt_omap() {
        unsafe {
            let session = SymSession::new(".");
            let proc = session.handle();

            let mem = VirtualAlloc(null_mut(), 0x2000, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!mem.is_null());
            let base = mem as u64;
            let raw_pe = build_pe_with_omap(Some(&[(0x1080, 0x5000), (0x1200, 0x5200)]), None);
            // Map headers at +0 and .rdata section at +0x1000
            std::ptr::copy_nonoverlapping(raw_pe.as_ptr(), mem.cast::<u8>(), 0x200);
            std::ptr::copy_nonoverlapping(
                raw_pe.as_ptr().add(0x200),
                mem.cast::<u8>().add(0x1000),
                0x600,
            );

            assert_eq!(
                SymLoadModule64(proc, null_mut(), null(), null(), base, 0x2000),
                base
            );
            let mut out = 0u64;
            assert_eq!(SymGetOmapBlockBase(proc, base + 0x1105, &mut out), TRUE);
            assert_eq!(out, base + 0x1080);
            assert_eq!(SymGetOmapBlockBase(proc, base + 0x12FF, &mut out), TRUE);
            assert_eq!(out, base + 0x1200);
            assert_eq!(SymGetOmapBlockBase(proc, base + 0x107F, &mut out), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_FOUND);

            // Corrupt OMAP ordering (non-ascending RVAs) -> ERROR_INVALID_DATA (never identity fallback)
            let omap_ptr = mem.cast::<u8>().add(0x1100);
            omap_ptr.cast::<u32>().write_unaligned(0x1300);
            omap_ptr.add(8).cast::<u32>().write_unaligned(0x1200);
            assert_eq!(SymGetOmapBlockBase(proc, base + 0x1250, &mut out), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_DATA);

            assert_eq!(VirtualFree(mem, 0, MEM_RELEASE), TRUE);
        }
    }

    struct DumpFixtureState {
        handle: HANDLE,
        order: Vec<u32>,
        mem_idx: usize,
        ctx_idx: usize,
        state_idx: usize,
        mod_idx: usize,
        data_idx: usize,
        fail_type: u32,
        debug_event: [u8; USERDUMP_DEBUG_EVENT_SIZE],
        regions: [[u8; USERDUMP_MEM_REGION_SIZE]; 2],
        contexts: [[u8; 24]; 2],
        states: [[u8; USERDUMP_THREAD_STATE_SIZE]; 2],
        mod_rec0: [u8; 24],
        mod_rec1: [u8; 28],
        mem_data: [[u8; 12]; 2],
    }

    impl DumpFixtureState {
        fn new(handle: HANDLE) -> Self {
            let mut s = Self {
                handle,
                order: Vec::new(),
                mem_idx: 0,
                ctx_idx: 0,
                state_idx: 0,
                mod_idx: 0,
                data_idx: 0,
                fail_type: 0,
                debug_event: [0x11; USERDUMP_DEBUG_EVENT_SIZE],
                regions: [
                    [0x22; USERDUMP_MEM_REGION_SIZE],
                    [0x23; USERDUMP_MEM_REGION_SIZE],
                ],
                contexts: [[0x33; 24], [0x34; 24]],
                states: [
                    [0x77; USERDUMP_THREAD_STATE_SIZE],
                    [0x78; USERDUMP_THREAD_STATE_SIZE],
                ],
                mod_rec0: [0u8; 24],
                mod_rec1: [0u8; 28],
                mem_data: [[0x55; 12], [0x56; 12]],
            };
            put_u64(&mut s.mod_rec0, 0, 0x1_4000_0000);
            put_u32(&mut s.mod_rec0, 8, 0x10000);
            put_u32(&mut s.mod_rec0, 12, 8);
            s.mod_rec0[16..24].copy_from_slice(b"app.exe\0");

            put_u64(&mut s.mod_rec1, 0, 0x1_8000_0000);
            put_u32(&mut s.mod_rec1, 8, 0x20000);
            put_u32(&mut s.mod_rec1, 12, 12);
            s.mod_rec1[16..28].copy_from_slice(b"helper.dll\0\0");
            s
        }
    }

    unsafe extern "win64" fn test_dump_callback(
        data_type: u32,
        data: *mut LPVOID,
        length: *mut u32,
        user_data: LPVOID,
    ) -> BOOL {
        let st = &mut *user_data.cast::<DumpFixtureState>();
        st.order.push(data_type);
        if st.fail_type == data_type {
            data.write_unaligned(0x1000 as LPVOID); // inaccessible
            length.write_unaligned(64);
            return TRUE;
        }
        match data_type {
            CB_FILE_HANDLE => {
                data.write_unaligned(st.handle);
                TRUE
            }
            CB_DEBUG_EVENT => {
                data.write_unaligned(st.debug_event.as_mut_ptr().cast());
                length.write_unaligned(USERDUMP_DEBUG_EVENT_SIZE as u32);
                TRUE
            }
            CB_MEMORY_REGION => {
                if st.mem_idx < st.regions.len() {
                    let ptr = st.regions[st.mem_idx].as_mut_ptr().cast();
                    st.mem_idx += 1;
                    data.write_unaligned(ptr);
                    length.write_unaligned(USERDUMP_MEM_REGION_SIZE as u32);
                    TRUE
                } else {
                    FALSE
                }
            }
            CB_THREAD_CONTEXT => {
                if st.ctx_idx < st.contexts.len() {
                    let ptr = st.contexts[st.ctx_idx].as_mut_ptr().cast();
                    let len = st.contexts[st.ctx_idx].len() as u32;
                    st.ctx_idx += 1;
                    data.write_unaligned(ptr);
                    length.write_unaligned(len);
                    TRUE
                } else {
                    FALSE
                }
            }
            CB_THREAD_STATE => {
                if st.state_idx < st.states.len() {
                    let ptr = st.states[st.state_idx].as_mut_ptr().cast();
                    st.state_idx += 1;
                    data.write_unaligned(ptr);
                    length.write_unaligned(USERDUMP_THREAD_STATE_SIZE as u32);
                    TRUE
                } else {
                    FALSE
                }
            }
            CB_MODULE => match st.mod_idx {
                0 => {
                    st.mod_idx = 1;
                    data.write_unaligned(st.mod_rec0.as_mut_ptr().cast());
                    length.write_unaligned(st.mod_rec0.len() as u32);
                    TRUE
                }
                1 => {
                    st.mod_idx = 2;
                    data.write_unaligned(st.mod_rec1.as_mut_ptr().cast());
                    length.write_unaligned(st.mod_rec1.len() as u32);
                    TRUE
                }
                _ => FALSE,
            },
            CB_MEMORY_DATA => {
                if st.data_idx < st.mem_data.len() {
                    let ptr = st.mem_data[st.data_idx].as_mut_ptr().cast();
                    let len = st.mem_data[st.data_idx].len() as u32;
                    st.data_idx += 1;
                    data.write_unaligned(ptr);
                    length.write_unaligned(len);
                    TRUE
                } else {
                    FALSE
                }
            }
            _ => FALSE,
        }
    }

    fn verify_userdump_bytes(bytes: &[u8]) {
        assert!(bytes.len() > USERDUMP_HEADER_SIZE);
        assert_eq!(&bytes[0x00..0x04], b"USER");
        assert_eq!(&bytes[0x04..0x08], b"DU64");
        assert_eq!(read_le_u32(bytes, 0x10), Some(IMAGE_FILE_MACHINE_AMD64));
        assert_eq!(read_le_u32(bytes, 0x14), Some(2)); // ThreadCount
        assert_eq!(read_le_u32(bytes, 0x18), Some(2)); // ModuleCount
        assert_eq!(read_le_u32(bytes, 0x1C), Some(2)); // MemoryRegionCount

        let rd64 =
            |off: usize| u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap()) as usize;
        let dbg_off = rd64(0x40);
        let mem_off = rd64(0x38);
        let thr_off = rd64(0x20);
        let tst_off = rd64(0x48);
        let mod_off = rd64(0x28);
        let dat_off = rd64(0x30);
        let ver_off = rd64(0x50);

        assert_eq!(dbg_off, 0x60);
        assert_eq!(mem_off, dbg_off + USERDUMP_DEBUG_EVENT_SIZE);
        assert_eq!(thr_off, mem_off + 2 * USERDUMP_MEM_REGION_SIZE);
        assert_eq!(tst_off, thr_off + 2 * 24);
        assert_eq!(mod_off, tst_off + 2 * USERDUMP_THREAD_STATE_SIZE);
        assert_eq!(dat_off, mod_off + 24 + 28);
        assert_eq!(ver_off, dat_off + 2 * 12);

        assert_eq!(
            &bytes[dbg_off..dbg_off + USERDUMP_DEBUG_EVENT_SIZE],
            &[0x11u8; USERDUMP_DEBUG_EVENT_SIZE]
        );
        assert_eq!(
            &bytes[mem_off..mem_off + USERDUMP_MEM_REGION_SIZE],
            &[0x22u8; USERDUMP_MEM_REGION_SIZE]
        );
        assert_eq!(&bytes[thr_off..thr_off + 24], &[0x33u8; 24]);
        assert_eq!(
            &bytes[tst_off..tst_off + USERDUMP_THREAD_STATE_SIZE],
            &[0x77u8; USERDUMP_THREAD_STATE_SIZE]
        );
        assert_eq!(&bytes[mod_off + 16..mod_off + 24], b"app.exe\0");
        assert_eq!(
            &bytes[mod_off + 24 + 16..mod_off + 24 + 28],
            b"helper.dll\0\0"
        );
        assert_eq!(&bytes[dat_off..dat_off + 12], &[0x55u8; 12]);
        assert_eq!(&bytes[dat_off + 12..dat_off + 24], &[0x56u8; 12]);

        let ver_slice = &bytes[ver_off..];
        assert!(ver_slice.len() >= 4 && ver_slice.len() % 2 == 0);
        let units: Vec<u16> = ver_slice
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(&units[units.len() - 2..], &[0u16, 0u16]);
        let decoded = String::from_utf16(&units).unwrap();
        assert!(decoded.contains("DRW: OS version\0"));
        assert!(decoded.contains("DRW: build\0"));
        assert!(decoded.contains("CRASH: OS SP\0"));
        assert!(decoded.contains("CRASH: Hotfixes\0none\0"));
    }

    #[test]
    fn create_user_dump_writes_path_and_handle_modes_and_cleans_up_on_error() {
        let mount = IsolatedMount::new();
        let cb = test_dump_callback as *const () as LPCVOID;
        crate::register_native_va(cb as u64, cb as usize);

        unsafe {
            // 1. DbgHelpCreateUserDumpW with odd-aligned UTF-16LE path
            let wide_path = strings::to_wide_z(r"M:\DbgRetail51\out_w.dmp");
            let mut raw_w = vec![0xCCu8; wide_path.len() * 2 + 2];
            std::ptr::copy_nonoverlapping(
                wide_path.as_ptr().cast::<u8>(),
                raw_w.as_mut_ptr().add(1),
                wide_path.len() * 2,
            );
            let mut st_w = DumpFixtureState::new(INVALID_HANDLE_VALUE);
            let handles_before = crate::handles::live_count();
            assert_eq!(
                DbgHelpCreateUserDumpW(raw_w.as_ptr().add(1).cast(), cb, addr_of_mut!(st_w).cast(),),
                TRUE
            );
            assert_eq!(crate::handles::live_count(), handles_before);
            assert_eq!(
                st_w.order,
                vec![6, 2, 2, 2, 3, 3, 3, 7, 7, 7, 4, 4, 4, 5, 5, 5]
            );
            verify_userdump_bytes(&fs::read(mount.base.join("out_w.dmp")).unwrap());

            // 2. DbgHelpCreateUserDump (ANSI) with FileName == NULL (CB_FILE_HANDLE = 8)
            let h_path = strings::to_wide_z(r"M:\DbgRetail51\out_handle.dmp");
            let h_file = CreateFileW(
                h_path.as_ptr(),
                GENERIC_READ_WRITE,
                0,
                null_mut(),
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert!(!h_file.is_null() && h_file != INVALID_HANDLE_VALUE);
            let mut st_h = DumpFixtureState::new(h_file);
            assert_eq!(
                DbgHelpCreateUserDump(null(), cb, addr_of_mut!(st_h).cast()),
                TRUE
            );
            assert_eq!(st_h.order[0], CB_FILE_HANDLE);
            // Caller still owns handle; CloseHandle must succeed.
            assert_eq!(CloseHandle(h_file), TRUE);
            verify_userdump_bytes(&fs::read(mount.base.join("out_handle.dmp")).unwrap());

            // 3. Failure mid-write deletes owned dump file and leaks no handle
            let mut st_fail = DumpFixtureState::new(INVALID_HANDLE_VALUE);
            st_fail.fail_type = CB_MODULE;
            let fail_a = u8::encode(r"M:\DbgRetail51\aborted.dmp");
            let handles_before_fail = crate::handles::live_count();
            assert_eq!(
                DbgHelpCreateUserDump(fail_a.as_ptr(), cb, addr_of_mut!(st_fail).cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(crate::handles::live_count(), handles_before_fail);
            assert!(!mount.base.join("aborted.dmp").exists());

            // 4. Null/unreadable callback and UNC path rejected without creating files
            assert_eq!(
                DbgHelpCreateUserDumpW(wide_path.as_ptr(), null(), null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let unc = strings::to_wide_z(r"\\server\share\escape.dmp");
            let mut st_unc = DumpFixtureState::new(INVALID_HANDLE_VALUE);
            assert_eq!(
                DbgHelpCreateUserDumpW(unc.as_ptr(), cb, addr_of_mut!(st_unc).cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
        }
    }
}
