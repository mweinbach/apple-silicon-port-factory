//! Offline symbol modules. Adapted from Wine 12.0-rc2
//! dlls/dbghelp/{module.c,pe_module.c} and include/dbghelp.h.
//! Copyright 1993, 1996 Eric Youngdale, 1999-2000 Ulrich Weigand,
//! 2000-2007 Eric Pouech. LGPL-2.1-or-later.
//!
//! A base address describes a range in the symbol table. No image is mapped,
//! executed or read from the target process. Resolve files through guest
//! mounts and never follow an embedded path to another machine.

use super::file_index::FileIndex;
use super::home_local::matching_debug_file;
use super::paths_local::{
    absolute_local, explicit_local, join, local_component, local_file, local_metadata, symbol_candidates,
    Identity, Unit,
};
use super::symbols::{install_module, Local, ModuleInfo, Typed};
use super::{
    parse_pdb_line_cache, proc_key, read_le_u16, read_le_u32, sym_table, MsfFile, PdbLineCache, SymModule,
    ERROR_INVALID_ADDRESS, MSF7_MAGIC, OPTIONS,
};
use crate::kernel32::{file, memory::inaccessible};
use crate::teb;
use crate::types::*;
use pe_image::consts::{IMAGE_DIRECTORY_ENTRY_DEBUG, IMAGE_DIRECTORY_ENTRY_EXPORT};
use pe_image::Pe;
use std::fs::File;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::sync::atomic::Ordering;

#[path = "managed.rs"]
mod managed;
#[path = "pdb_globals.rs"]
mod pdb_globals;
#[path = "pdb_publics.rs"]
mod pdb_publics;

const SLMFLAG_VIRTUAL: u32 = 1;
const SLMFLAG_NO_SYMBOLS: u32 = 4;
const IMAGE_FILE_DEBUG_STRIPPED: u16 = 0x0200;
const DBHHEADER_CVMISC: u32 = 2;
const DBHHEADER_PDBGUID: u32 = 3;
const SYMOPT_LOAD_ANYTHING: u32 = 0x40;
const SYMOPT_EXACT_SYMBOLS: u32 = 0x400;
const SYMOPT_PUBLICS_ONLY: u32 = 0x4000;
const SYMOPT_NO_PUBLICS: u32 = 0x8000;
const SYMOPT_IGNORE_IMAGEDIR: u32 = 0x0020_0000;
const SYM_PDB: u32 = 3;
const SYM_EXPORT: u32 = 4;
pub(super) const SYM_VIRTUAL: u32 = 8;
const ERROR_FILE_TOO_LARGE: u32 = 223;
const BAD_IMAGE: u32 = err::ERROR_BAD_EXE_FORMAT;
const MAX_PATH_CAP: usize = 261;
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_NAME: usize = 2000;

type Result<T> = std::result::Result<T, u32>;

fn word(bytes: &[u8], offset: usize) -> Result<u16> {
    read_le_u16(bytes, offset).ok_or(BAD_IMAGE)
}

fn dword(bytes: &[u8], offset: usize) -> Result<u32> {
    read_le_u32(bytes, offset).ok_or(BAD_IMAGE)
}

fn basename(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or_default()
}

fn module_name(name: &str) -> String {
    let name = basename(name).to_lowercase();
    if let Some((stem, ext)) = name.rsplit_once('.') {
        if !stem.is_empty() && matches!(ext, "acm" | "dll" | "drv" | "exe" | "ocx" | "vxd" | "pdb") {
            return stem.to_owned();
        }
    }
    name
}

fn io_error(error: std::io::Error) -> u32 {
    errno_to_win32(error.raw_os_error().unwrap_or_default())
}

fn read_file(file: &File, name: &str, limit: u64) -> Result<Vec<u8>> {
    let metadata = local_metadata(file, name)?;
    if metadata.len() > limit.min(MAX_FILE_BYTES) {
        return Err(ERROR_FILE_TOO_LARGE);
    }
    let len = metadata.len() as usize;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    bytes.resize(len, 0);
    file.read_exact_at(&mut bytes, 0).map_err(io_error)?;
    Ok(bytes)
}

fn read_path(name: &str) -> Result<Vec<u8>> {
    read_limited(name, MAX_FILE_BYTES)
}

pub(super) fn read_limited(name: &str, limit: u64) -> Result<Vec<u8>> {
    let path = local_file(name)?;
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(io_error)?;
    read_file(&file, name, limit)
}

fn image_bytes(handle: HANDLE, name: &str, search: &str) -> Result<(String, Vec<u8>)> {
    if !handle.is_null() {
        // Borrow the caller's disk handle. Positioned reads preserve its file
        // pointer, and the inode check rules out stale or remounted guest paths.
        let obj = file::get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
        if obj.kind != file::FileKind::Disk {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        const READ: u32 = 0x8000_0000 | 0x1000_0000 | 1; // GENERIC_READ, GENERIC_ALL, FILE_READ_DATA
        if obj.access & READ == 0 {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let guest = absolute_local(&obj.win_path)?;
        let bytes = read_file(obj.file(), &guest, MAX_FILE_BYTES)?;
        return Ok((guest, bytes));
    }
    if name.is_empty() || basename(name).is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let full = absolute_local(name)?;
    match read_path(&full) {
        Ok(bytes) => return Ok((full, bytes)),
        Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => {}
        Err(error) => return Err(error),
    }
    for dir in search.split(';').filter(|d| !d.is_empty()) {
        let Ok(candidate) = absolute_local(&join(dir, basename(name))) else { continue };
        match read_path(&candidate) {
            Ok(bytes) => return Ok((candidate, bytes)),
            Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND | err::ERROR_ACCESS_DENIED) => {}
            Err(error) => return Err(error),
        }
    }
    Err(err::ERROR_NO_MORE_FILES)
}

fn parse_pe(bytes: &[u8]) -> Result<(Pe<'_>, u32, u32)> {
    let nt = dword(bytes, 60)? as usize;
    if !bytes.starts_with(b"MZ") || nt < 64 || bytes.get(nt..nt + 4) != Some(b"PE\0\0") {
        return Err(BAD_IMAGE);
    }
    let sections = word(bytes, nt + 6)? as usize;
    let optional = nt + 24;
    let len = word(bytes, nt + 20)? as usize;
    let table_end = optional + len + 40 * sections;
    if !(1..=96).contains(&sections)
        || table_end > bytes.len()
        || len < 112
        || word(bytes, optional)? != 0x20b
        || dword(bytes, optional + 108)? as usize > (len - 112) / 8
    {
        return Err(BAD_IMAGE);
    }
    let pe = Pe::parse(bytes).map_err(|_| BAD_IMAGE)?;
    let h = &pe.headers;
    if !(table_end..=bytes.len()).contains(&(h.size_of_headers as usize))
        || h.size_of_headers > h.size_of_image
        || pe.sections.len() != sections
    {
        return Err(BAD_IMAGE);
    }
    let mut end = h.size_of_headers;
    let mut raw_ranges = Vec::with_capacity(sections);
    for section in &pe.sections {
        let len = section.raw_size.max(section.virtual_size);
        if len == 0 {
            continue;
        }
        if section.rva < end {
            return Err(BAD_IMAGE);
        }
        end = section.rva.checked_add(len).ok_or(BAD_IMAGE)?;
        if end > h.size_of_image
            || (section.raw_size != 0
                && (section.raw_offset < h.size_of_headers
                    || section.raw_offset as usize + section.raw_size as usize > bytes.len()))
        {
            return Err(BAD_IMAGE);
        }
        if section.raw_size != 0 {
            let stop = section.raw_offset.checked_add(section.raw_size).ok_or(BAD_IMAGE)?;
            raw_ranges.push((section.raw_offset, stop));
        }
    }
    raw_ranges.sort_unstable();
    if raw_ranges.windows(2).any(|pair| pair[1].0 < pair[0].1) {
        return Err(BAD_IMAGE);
    }
    Ok((pe, dword(bytes, nt + 8)?, dword(bytes, optional + 64)?))
}

/// Translate RVAs with Pe, but do not allow a read to cross into unrelated
/// file data, a virtual zero-fill tail or an overlay past the last section.
fn tail<'a>(pe: &Pe<'a>, rva: u32) -> Result<&'a [u8]> {
    if rva == 0 {
        return Err(BAD_IMAGE);
    }
    let len = if rva < pe.headers.size_of_headers {
        pe.headers.size_of_headers - rva
    } else {
        let section = pe.section_for_rva(rva).ok_or(BAD_IMAGE)?;
        section.raw_size.checked_sub(rva - section.rva).ok_or(BAD_IMAGE)?
    };
    pe.bytes_at(rva, len as usize).map_err(|_| BAD_IMAGE)
}

pub(super) fn span<'a>(pe: &Pe<'a>, rva: u32, len: usize) -> Result<&'a [u8]> {
    if len == 0 {
        return Ok(&[]);
    }
    tail(pe, rva)?.get(..len).ok_or(BAD_IMAGE)
}

fn directory<'a>(pe: &Pe<'a>, index: usize) -> Result<&'a [u8]> {
    let dir = pe.headers.dir(index);
    if (dir.rva == 0) != (dir.size == 0) {
        return Err(BAD_IMAGE);
    }
    span(pe, dir.rva, dir.size as usize)
}

fn string(data: &[u8], limit: usize) -> Result<&str> {
    let end = data.iter().take(limit + 1).position(|&b| b == 0).ok_or(BAD_IMAGE)?;
    if end == 0 {
        return Err(BAD_IMAGE);
    }
    std::str::from_utf8(&data[..end]).map_err(|_| BAD_IMAGE)
}

fn exports(pe: &Pe<'_>, size: u32) -> Result<Vec<(String, u32)>> {
    let dir = directory(pe, IMAGE_DIRECTORY_ENTRY_EXPORT)?;
    if dir.is_empty() {
        return Ok(Vec::new());
    }
    let start = pe.headers.dir(IMAGE_DIRECTORY_ENTRY_EXPORT).rva;
    let end = start.checked_add(dir.len() as u32).ok_or(BAD_IMAGE)?;
    let dll_name = dword(dir, 12)?;
    if dll_name != 0 && !string(tail(pe, dll_name)?, MAX_NAME)?.is_ascii() {
        return Err(BAD_IMAGE);
    }
    let functions = dword(dir, 20)? as usize;
    let names = dword(dir, 24)? as usize;
    if functions > 65536 || names > 65536 {
        return Err(BAD_IMAGE);
    }
    let addresses = span(pe, dword(dir, 28)?, functions * 4)?;
    let pointers = span(pe, dword(dir, 32)?, names * 4)?;
    let ordinals = span(pe, dword(dir, 36)?, names * 2)?;
    let forwarded = start..end;
    for entry in addresses.chunks_exact(4) {
        let rva = dword(entry, 0)?;
        if forwarded.contains(&rva) {
            // A forwarded export names another module. It has no code/data
            // address in this image. Never treat its string as a function.
            let target = string(&dir[(rva - start) as usize..], MAX_NAME)?;
            if !target.is_ascii() || !target.contains('.') {
                return Err(BAD_IMAGE);
            }
        } else if rva != 0 && rva >= pe.headers.size_of_headers && pe.section_for_rva(rva).is_none() {
            return Err(BAD_IMAGE);
        }
    }

    let mut result = Vec::new();
    let mut name_budget = 16 * 1024 * 1024usize;
    for i in 0..names {
        let name = string(tail(pe, dword(pointers, i * 4)?)?, MAX_NAME)?;
        if !name.is_ascii() {
            return Err(BAD_IMAGE);
        }
        name_budget = name_budget.checked_sub(name.len()).ok_or(BAD_IMAGE)?;
        let ordinal = word(ordinals, i * 2)? as usize;
        let rva = dword(addresses, ordinal * 4)?;
        if rva != 0 && rva < size && !forwarded.contains(&rva) {
            result.push((name.to_owned(), rva));
        }
    }
    Ok(result)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PdbId {
    guid: [u8; 16],
    age: u32,
    sig: u32,
}

impl PdbId {
    fn record(self, info: &mut ModuleInfo) {
        info.pdb_guid = self.guid;
        info.pdb_age = self.age;
        info.pdb_sig = if self.guid == [0; 16] { self.sig } else { 0 };
    }
}

fn cv_record(blob: &[u8]) -> Result<Option<(&str, PdbId)>> {
    let (id, header) = match blob.get(..4).ok_or(BAD_IMAGE)? {
        b"RSDS" => (
            PdbId {
                guid: blob.get(4..20).ok_or(BAD_IMAGE)?.try_into().map_err(|_| BAD_IMAGE)?,
                age: dword(blob, 20)?,
                sig: 0,
            },
            24,
        ),
        b"NB10" => (PdbId { guid: [0; 16], age: dword(blob, 12)?, sig: dword(blob, 8)? }, 16),
        _ => return Ok(None),
    };
    // Only a basename can participate in the guest-local search, even
    // when the compiler recorded an absolute build-machine path.
    let leaf = basename(string(&blob[header..], 32_767)?);
    Ok((!leaf.contains(['%', ';']) && local_component(leaf).is_ok()).then_some((leaf, id)))
}

fn debug_data<'a>(pe: &Pe<'a>, entry: &[u8]) -> Result<&'a [u8]> {
    let len = dword(entry, 16)? as usize;
    let rva = dword(entry, 20)?;
    let offset = dword(entry, 24)? as usize;
    if offset != 0 {
        let data = pe.data().get(offset..offset + len).ok_or(BAD_IMAGE)?;
        // Raw-only debug data may live in the file overlay. If both
        // coordinates exist they must describe the same original bytes.
        if rva != 0 && span(pe, rva, len)?.as_ptr() != data.as_ptr() {
            return Err(BAD_IMAGE);
        }
        Ok(data)
    } else {
        span(pe, rva, len)
    }
}

fn codeview<'a>(pe: &Pe<'a>) -> Result<Option<(&'a str, PdbId)>> {
    let dir = directory(pe, IMAGE_DIRECTORY_ENTRY_DEBUG)?;
    if dir.len() % 28 != 0 || dir.len() / 28 > 65536 {
        return Err(BAD_IMAGE);
    }
    let mut selected: Option<(&str, PdbId)> = None;
    for entry in dir.chunks_exact(28) {
        if dword(entry, 12)? != 2 {
            continue;
        }
        if let Some(record) = cv_record(debug_data(pe, entry)?)? {
            if let Some((name, id)) = selected {
                if !name.eq_ignore_ascii_case(record.0) || id != record.1 {
                    log::warn!("dbghelp!SymLoadModuleEx cannot disambiguate multiple CodeView identities");
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
            } else {
                selected = Some(record);
            }
        }
    }
    Ok(selected)
}

// IMAGE_DEBUG_MISC_EXENAME holds a build-time path. As for CodeView,
// use only its final component beneath the configured symbol roots.
fn misc_name(blob: &[u8]) -> Result<String> {
    let length = dword(blob, 4)? as usize;
    let name = blob.get(12..length).ok_or(BAD_IMAGE)?;
    if dword(blob, 0)? != 1 || !matches!(blob[8], 0 | 1) {
        log::warn!("dbghelp!SymLoadModuleEx unsupported IMAGE_DEBUG_MISC type or encoding");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let text = if blob[8] == 0 {
        string(name, 32767)?.to_owned()
    } else {
        let chars = name.chunks_exact(2).take(32768).map(|p| u16::from_le_bytes([p[0], p[1]]));
        let end = chars.clone().position(|v| v == 0).ok_or(BAD_IMAGE)?;
        String::from_utf16(&chars.take(end).collect::<Vec<_>>()).map_err(|_| BAD_IMAGE)?
    };
    let leaf = basename(&text);
    if leaf.contains(['%', ';']) || local_component(leaf).is_err() {
        return Err(BAD_IMAGE);
    }
    Ok(leaf.to_owned())
}

// A stripped PE can point at a separate debug image. Use the timestamp
// and SizeOfImage from the file, never a caller's shortened logical range.
// Only unambiguous AMD64 RSDS identities are useful for the MSF 7 reader.
fn separate_codeview(
    pe: &Pe<'_>,
    image: &str,
    search: &str,
    timestamp: u32,
    opts: u32,
) -> Result<Option<(String, PdbId)>> {
    let mut name = None;
    for entry in directory(pe, IMAGE_DIRECTORY_ENTRY_DEBUG)?.chunks_exact(28) {
        if dword(entry, 12)? == 4 {
            if name.is_some() {
                log::warn!("dbghelp!SymLoadModuleEx requires a single separate DBG reference");
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            name = Some(misc_name(debug_data(pe, entry)?)?);
        }
    }
    let Some(dbgfile) = name else { return Ok(None) };
    let input = FileIndex {
        timestamp,
        size: pe.headers.size_of_image,
        stripped: true,
        dbgfile,
        ..Default::default()
    };
    let found = matching_debug_file(image, search, &input, opts & SYMOPT_IGNORE_IMAGEDIR == 0, |dbg| {
        if dbg.machine != 0x8664 || dbg.omap || dbg.mixed_cv || dbg.guid == [0; 16] {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let leaf = basename(&dbg.pdbfile);
        if leaf.contains(['%', ';']) || local_component(leaf).is_err() {
            return Err(BAD_IMAGE);
        }
        Ok(())
    });
    match found {
        Ok((_, dbg)) => {
            let id = PdbId { guid: dbg.guid, age: dbg.age, sig: 0 };
            Ok(Some((basename(&dbg.pdbfile).to_owned(), id)))
        }
        Err(err::ERROR_FILE_NOT_FOUND) => Ok(None),
        Err(error) => {
            if error == err::ERROR_NOT_SUPPORTED {
                log::warn!("dbghelp!SymLoadModuleEx requires a separate AMD64 DBG with one RSDS and no OMAP");
            }
            Err(error)
        }
    }
}

fn needs_omap(pe: &Pe<'_>) -> Result<bool> {
    // IMAGE_DEBUG_TYPE_OMAP_TO_SRC / FROM_SRC can also appear in the PE
    // itself. In that case the PDB's original addresses cannot be used as
    // module RVAs, even when the PDB has an exact signature.
    for entry in directory(pe, IMAGE_DIRECTORY_ENTRY_DEBUG)?.chunks_exact(28) {
        if matches!(dword(entry, 12)?, 7 | 8) && dword(entry, 16)? != 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Validate the MSF directory geometry before allowing stream allocations.
/// Every included stream block must belong to this file, and one block
/// cannot account for an arbitrarily large number of logical stream bytes.
fn pdb_info(bytes: &[u8]) -> Result<(PdbId, MsfFile<'_>)> {
    let block = dword(bytes, 32)? as usize;
    let count = dword(bytes, 40)? as usize;
    let directory_len = dword(bytes, 44)? as usize;
    let map = dword(bytes, 52)? as usize;
    if !bytes.starts_with(MSF7_MAGIC)
        || !(512..=65536).contains(&block)
        || !block.is_power_of_two()
        || count * block > bytes.len()
        || map == 0
        || map >= count
        || directory_len < 4
        || directory_len > (1 + 65536 + count) * 4
        || directory_len.div_ceil(block) > block / 4
    {
        return Err(BAD_IMAGE);
    }
    let mut used = vec![false; count];
    used[0] = true;
    used[map] = true;
    for i in 0..directory_len.div_ceil(block) {
        let page = dword(bytes, map * block + i * 4)? as usize;
        if page >= count || std::mem::replace(&mut used[page], true) {
            return Err(BAD_IMAGE);
        }
    }
    let msf = MsfFile::parse(bytes).ok_or(BAD_IMAGE)?;
    for (size, pages) in &msf.streams {
        if *size > bytes.len() || size.div_ceil(block) != pages.len() {
            return Err(BAD_IMAGE);
        }
        for &page in pages {
            let page = page as usize;
            if page >= count || std::mem::replace(&mut used[page], true) {
                return Err(BAD_IMAGE);
            }
        }
    }
    let prefix = |index: usize, len: usize| {
        let (size, blocks) = msf.streams.get(index)?;
        if *size < len {
            return None;
        }
        let start = *blocks.first()? as usize * block;
        bytes.get(start..start + len)
    };
    let info = prefix(1, 28).ok_or(BAD_IMAGE)?;
    let dbi = prefix(3, 64).ok_or(BAD_IMAGE)?;
    // Match the versioned layout accepted by the local symbol indexer.
    // Newer, unknown layouts are not interchangeable with these offsets.
    if dword(info, 0)? != 20000404 || dword(dbi, 0)? != u32::MAX || dword(dbi, 4)? != 19990903 {
        return Err(BAD_IMAGE);
    }
    let id = PdbId {
        guid: info[12..28].try_into().map_err(|_| BAD_IMAGE)?,
        // Wine tests/path.c deliberately varies the Info stream age to
        // distinguish it from the DBI age used for symbol matching.
        age: dword(dbi, 8)?,
        sig: dword(info, 4)?,
    };
    Ok((id, msf))
}

struct PdbSymbols {
    cache: Option<PdbLineCache>,
    publics: Vec<(String, u32, u32)>,
    typed: Vec<Typed>,
}

// Prefer typed records only for exact matches. Distinct aliases of an
// address, and overloads at other addresses, remain discoverable.
fn is_typed(records: &[Typed], name: &str, rva: u32) -> bool {
    records.binary_search_by(|s| (s.rva, s.name.as_str()).cmp(&(rva, name))).is_ok()
}

fn pdb_symbols(msf: &MsfFile<'_>, size: u32, opts: u32) -> Result<PdbSymbols> {
    // Require the PDB's own section table. Never synthesize addresses or
    // fall back to inspecting memory at the caller-provided image base.
    let mut cache = if opts & SYMOPT_PUBLICS_ONLY == 0 {
        // The caller has already checked the GUID and DBI age of these
        // immutable bytes. The legacy parser's optional check uses Info age.
        parse_pdb_line_cache(msf.data, &[], None)
    } else {
        None
    };
    if cache.as_ref().is_some_and(|c| c.lines.iter().any(|line| line.rva >= size)) {
        return Err(BAD_IMAGE);
    }
    let types = cache.as_mut().and_then(|cache| cache.types.as_mut());
    let index = pdb_publics::Index::open(msf, size, opts & SYMOPT_NO_PUBLICS == 0, types.is_some())?;
    let mut publics = if let Some(index) = &index { index.publics()? } else { Vec::new() };
    let typed = match (index.as_ref(), types) {
        (Some(index), Some(table)) => pdb_globals::parse(msf, index, table)?,
        _ => Vec::new(),
    };
    if !typed.is_empty() {
        publics.retain(|(name, rva, _)| !is_typed(&typed, name, *rva));
    }
    if cache.is_none() && publics.is_empty() && typed.is_empty() {
        log::warn!("dbghelp!SymLoadModuleEx has no supported indexed PDB records for options {opts:#x}");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(PdbSymbols { cache, publics, typed })
}

struct PdbMatch {
    name: String,
    id: PdbId,
    symbols: PdbSymbols,
    rank: u8,
}

const EXACT: u8 = 3;

fn find_pdb(image: &str, search: &str, cv: Option<(&str, PdbId)>, size: u32, opts: u32) -> Option<PdbMatch> {
    let filename = basename(image);
    let loose = opts & (SYMOPT_LOAD_ANYTHING | SYMOPT_EXACT_SYMBOLS) == SYMOPT_LOAD_ANYTHING;
    let stem;
    let leaf = match cv {
        Some((leaf, _)) => leaf,
        None if loose => {
            stem = format!("{}.pdb", filename.rsplit_once('.').map_or(filename, |(s, _)| s));
            &stem
        }
        None => return None,
    };
    let mut best: Option<PdbMatch> = None;
    let identity = cv.and_then(|(_, id)| Identity::pdb(id.guid, id.sig, id.age));
    for name in symbol_candidates(image, search, leaf, identity, opts & SYMOPT_IGNORE_IMAGEDIR == 0) {
        let Ok(bytes) = read_path(&name) else { continue };
        let Ok((id, msf)) = pdb_info(&bytes) else { continue };
        // Prefer an exact match even if the caller also permits a mismatch.
        // As in Wine's path_find_symbol_file, preserve search order on ties.
        let rank = cv.map_or(0, |(_, expected)| {
            let signature = if expected.guid != [0; 16] {
                id.guid == expected.guid
            } else {
                expected.sig != 0 && id.sig == expected.sig
            };
            u8::from(signature) * 2 + u8::from(id.age == expected.age)
        });
        if (rank != EXACT && !loose) || best.as_ref().is_some_and(|m| m.rank >= rank) {
            continue;
        }
        let Ok(symbols) = pdb_symbols(&msf, size, opts) else { continue };
        let found = PdbMatch { name, id, symbols, rank };
        if rank == EXACT || cv.is_none() {
            return Some(found);
        }
        best = Some(found);
    }
    best
}

// MODLOAD_DATA and its payload are optional, caller-supplied buffers.
// Snapshot both once. All offsets below are relative to these copies,
// and no reference to caller memory is retained in the module table.
fn copied_header(address: usize, bytes: &mut [u8]) -> Result<()> {
    if inaccessible(address, bytes.len(), false).is_some() || !crate::crash::safe_read(address as u64, bytes)
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

fn supplied_pdb(
    data: LPVOID,
    image: &str,
    search: &str,
    size: u32,
    opts: u32,
    info: &mut ModuleInfo,
) -> Result<PdbSymbols> {
    // Microsoft DbgHelp.h, Win64 MODLOAD_DATA. The pointer field is at
    // byte 8 and the two trailing DWORDs are at bytes 16 and 20.
    let mut header = [0u8; 24];
    copied_header(data as usize, &mut header)?;
    if dword(&header, 0)? != 24 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let kind = dword(&header, 4)?;
    let address = usize::from_le_bytes(header[8..16].try_into().unwrap());
    let length = dword(&header, 16)? as usize;
    let flags = dword(&header, 20)?;
    if flags != 0 || !matches!(kind, DBHHEADER_CVMISC | DBHHEADER_PDBGUID) {
        log::warn!("dbghelp!SymLoadModuleEx unsupported MODLOAD_DATA kind {kind:#x} flags {flags:#x}");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let image = explicit_local(image)?;
    if kind == DBHHEADER_PDBGUID {
        // MODLOAD_PDBGUID_PDBAGE applies to a directly supplied local PDB.
        if length != 20 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let mut expected = [0u8; 20];
        copied_header(address, &mut expected)?;
        let bytes = read_path(&image)?;
        let (id, msf) = pdb_info(&bytes)?;
        if id.guid == [0; 16] || id.guid != expected[..16] || id.age != dword(&expected, 16)? {
            return Err(err::ERROR_INVALID_DATA);
        }
        id.record(info);
        info.pdb = image;
        return pdb_symbols(&msf, size, opts);
    }

    // A single MODLOAD_CVMISC with an in-buffer CodeView record. The
    // structure is 40 bytes on Win64. Both cCV and cMisc are size_t.
    if !(40..=40 + 24 + 32768).contains(&length) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut block = vec![0u8; length];
    copied_header(address, &mut block)?;
    let offset = dword(&block, 0)? as usize;
    let len = usize::from_le_bytes(block[8..16].try_into().unwrap());
    if dword(&block, 16)? != 0 || block[24..32] != [0; 8] {
        log::warn!("dbghelp!SymLoadModuleEx unsupported MODLOAD_CVMISC Misc record");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let declared = dword(&block, 36)?;
    if offset < 40 || (declared != 0 && declared != size) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let record = block.get(offset..).and_then(|tail| tail.get(..len)).ok_or(err::ERROR_INVALID_PARAMETER)?;
    let (leaf, expected) = cv_record(record)?.ok_or(BAD_IMAGE)?;
    if expected.guid == [0; 16] {
        if expected.sig != 0 {
            log::warn!("dbghelp!SymLoadModuleEx does not support a legacy synthetic CodeView identity");
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        return Err(err::ERROR_INVALID_DATA);
    }
    // The caller's immutable identity takes precedence over any permissive
    // matching option. The supplied binary itself need not exist on disk.
    let found = find_pdb(&image, search, Some((leaf, expected)), size, opts & !SYMOPT_LOAD_ANYTHING)
        .ok_or(err::ERROR_FILE_NOT_FOUND)?;
    info.timestamp = dword(&block, 32)?;
    info.loaded_image.clear();
    info.pdb = found.name;
    found.id.record(info);
    Ok(found.symbols)
}

unsafe fn load<T: Unit>(
    process: HANDLE,
    file: HANDLE,
    image: *const T,
    module: *const T,
    base: u64,
    size: u32,
    data: LPVOID,
    flags: u32,
) -> Result<u64> {
    let search = {
        let sessions = sym_table().lock().unwrap();
        let session = sessions.get(&proc_key(process)).ok_or(err::ERROR_INVALID_HANDLE)?;
        if base != 0 && session.modules.iter().any(|m| m.base == base) {
            // The caller can distinguish this result from failure via GetLastError.
            teb::set_last_error(err::ERROR_SUCCESS);
            return Ok(0);
        }
        session.search_path.clone()
    };
    if (!data.is_null() && (flags != 0 || !file.is_null()))
        || flags & !(SLMFLAG_VIRTUAL | SLMFLAG_NO_SYMBOLS) != 0
    {
        log::warn!(
            "dbghelp!SymLoadModuleEx unsupported load request (flags {flags:#x}, MODLOAD_DATA {})",
            !data.is_null()
        );
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let image = T::read(image, MAX_PATH_CAP)?;
    let alias = T::read(module, MAX_PATH_CAP)?;
    let mut info = ModuleInfo {
        loaded_image: image.clone(),
        alias: (!alias.is_empty()).then_some(alias),
        ..Default::default()
    };
    let mut entry = SymModule { base, size, module_name: String::new(), image_name: image };
    let mut symbols = Vec::new();
    let mut lines = None;
    let opts = OPTIONS.load(Ordering::Relaxed);
    if !data.is_null() {
        if base == 0 || size == 0 || entry.image_name.is_empty() || base.checked_add(size as u64).is_none() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let records = supplied_pdb(data, &entry.image_name, &search, size, opts, &mut info)?;
        info.sym_type = SYM_PDB;
        info.publics = records.publics;
        info.typed = records.typed;
        lines = records.cache;
    } else if flags & SLMFLAG_VIRTUAL != 0 {
        info.sym_type = SYM_VIRTUAL;
    } else {
        let (loaded, bytes) = image_bytes(file, &entry.image_name, &search)?;
        if entry.image_name.is_empty() {
            entry.image_name = loaded.clone();
        }
        info.loaded_image = loaded;
        if bytes.starts_with(MSF7_MAGIC) {
            if base == 0 || size == 0 {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            let (id, msf) = pdb_info(&bytes)?;
            id.record(&mut info);
            if flags & SLMFLAG_NO_SYMBOLS == 0 {
                let records = pdb_symbols(&msf, size, opts)?;
                lines = records.cache;
                info.publics = records.publics;
                info.typed = records.typed;
                info.sym_type = SYM_PDB;
                info.pdb = info.loaded_image.clone();
            }
        } else {
            let (pe, timestamp, checksum) = parse_pe(&bytes)?;
            info.timestamp = timestamp;
            info.checksum = checksum;
            if base == 0 {
                entry.base = pe.headers.image_base;
            }
            if size == 0 {
                entry.size = pe.headers.size_of_image;
            }
            info.unwind = super::unwind_info::Catalog::capture(&pe, entry.size);
            let direct = codeview(&pe)?;
            let separate = direct.is_none() && pe.headers.characteristics & IMAGE_FILE_DEBUG_STRIPPED != 0;
            let extra = if separate && flags & SLMFLAG_NO_SYMBOLS == 0 {
                if needs_omap(&pe)? {
                    log::warn!("dbghelp!SymLoadModuleEx cannot resolve separate debug data with PE OMAP");
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
                separate_codeview(&pe, &info.loaded_image, &search, timestamp, opts)?
            } else {
                None
            };
            let cv = direct.or_else(|| extra.as_ref().map(|(name, id)| (name.as_str(), *id)));
            if let Some((_, id)) = cv {
                // A CodeView record identifies the requested symbols even
                // when none were loaded or their identity did not match.
                id.record(&mut info);
            }
            if flags & SLMFLAG_NO_SYMBOLS == 0 {
                // A malformed optional metadata stream must not invalidate
                // otherwise independent native exports or PDB records.
                match managed::methods(&pe, entry.size, opts & SYMOPT_PUBLICS_ONLY != 0) {
                    Ok(methods) => info.methods = methods,
                    Err(error) => log::warn!("DbgHelp omitted invalid or unsupported MethodDef records ({error})"),
                }
                if opts & (SYMOPT_NO_PUBLICS | SYMOPT_EXACT_SYMBOLS) == 0 {
                    symbols = exports(&pe, entry.size)?;
                    if !symbols.is_empty() {
                        info.sym_type = SYM_EXPORT;
                    }
                }
                let pdb = if separate {
                    // Never use a loose PDB or a guessed filename to bridge
                    // a missing link in the PE -> DBG -> PDB chain.
                    find_pdb(&info.loaded_image, &search, cv, entry.size, opts & !SYMOPT_LOAD_ANYTHING)
                } else if needs_omap(&pe)? {
                    log::warn!("dbghelp!SymLoadModuleEx skipped PDB addresses for an OMAP-transformed image");
                    None
                } else {
                    find_pdb(&info.loaded_image, &search, cv, entry.size, opts)
                };
                if let Some(found) = pdb {
                    info.pdb_unmatched = found.rank != EXACT;
                    if info.pdb_unmatched {
                        found.id.record(&mut info);
                    }
                    info.pdb = found.name;
                    info.sym_type = SYM_PDB;
                    lines = found.symbols.cache;
                    info.publics = found.symbols.publics;
                    info.typed = found.symbols.typed;
                    if !symbols.is_empty() && !info.publics.is_empty() {
                        // Prefer the PDB record, which also identifies code.
                        // Keep distinct aliases sharing the same address.
                        info.publics.sort_unstable_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
                        symbols.retain(|(name, rva)| {
                            info.publics.binary_search_by(|(n, r, _)| (r, n).cmp(&(rva, name))).is_err()
                        });
                    }
                }
            }
        }
    }
    if !info.typed.is_empty() {
        symbols.retain(|(name, rva)| !is_typed(&info.typed, name, *rva));
    }
    // ModuleName is an alternate lookup name. Only ImageName populates
    // IMAGEHLP_MODULE64.ModuleName, including for anonymous virtual ranges.
    entry.module_name = module_name(&entry.image_name);
    let address = install_module(process, entry, info, symbols, lines)?;
    if address == 0 && base == 0 {
        return Err(ERROR_INVALID_ADDRESS);
    }
    Ok(address)
}

fn finish(result: Result<u64>) -> u64 {
    result.unwrap_or_else(|error| {
        teb::set_last_error(error);
        0
    })
}

pub unsafe extern "win64" fn SymLoadModuleEx(
    process: HANDLE,
    file: HANDLE,
    image: LPCSTR,
    module: LPCSTR,
    base: u64,
    size: u32,
    data: LPVOID,
    flags: u32,
) -> u64 {
    finish(load(process, file, image, module, base, size, data, flags))
}

pub unsafe extern "win64" fn SymLoadModuleExW(
    process: HANDLE,
    file: HANDLE,
    image: LPCWSTR,
    module: LPCWSTR,
    base: u64,
    size: u32,
    data: LPVOID,
    flags: u32,
) -> u64 {
    finish(load(process, file, image, module, base, size, data, flags))
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::{
        paths_local::tests::{Fixture, Session, ROOT},
        symbols::SymFromName,
        tests::build_minimal_pdb_with_id,
        SymGetModuleInfo64, SymSetOptions,
    };
    use super::*;
    use crate::kernel32::threads::CloseHandle;
    use std::ptr::{null, null_mut};

    const BASE: u64 = 0x1_8240_0000;
    const GUID: [u8; 16] = [0x51; 16];
    const OPTIONAL: usize = 0x98;
    const DIR: usize = OPTIONAL + 112;
    const SECTION: usize = OPTIONAL + 240;

    fn put(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    pub fn mock_pe() -> Vec<u8> {
        // One .rdata section with two aliases for a direct export and one
        // forwarder. No executable code or external image is needed.
        let mut b = vec![0u8; 0x800];
        b[..2].copy_from_slice(b"MZ");
        put(&mut b, 0x3c, 0x80);
        b[0x80..0x84].copy_from_slice(b"PE\0\0");
        put(&mut b, 0x84, 0x0001_8664);
        put(&mut b, 0x88, 0x1304_5678);
        put(&mut b, 0x94, 0x2022_00f0);
        put(&mut b, OPTIONAL, 0x20b);
        b[OPTIONAL + 24..OPTIONAL + 32].copy_from_slice(&BASE.to_le_bytes());
        put(&mut b, OPTIONAL + 32, 0x1000);
        put(&mut b, OPTIONAL + 36, 0x200);
        put(&mut b, OPTIONAL + 56, 0x2000);
        put(&mut b, OPTIONAL + 60, 0x200);
        put(&mut b, OPTIONAL + 64, 0x7654_3210);
        put(&mut b, OPTIONAL + 108, 16);
        put(&mut b, DIR, 0x1000);
        put(&mut b, DIR + 4, 0xc0);
        b[SECTION..SECTION + 6].copy_from_slice(b".rdata");
        put(&mut b, SECTION + 8, 0x600);
        put(&mut b, SECTION + 12, 0x1000);
        put(&mut b, SECTION + 16, 0x600);
        put(&mut b, SECTION + 20, 0x200);
        put(&mut b, SECTION + 36, 0x4000_0040);

        put(&mut b, 0x20c, 0x1030);
        put(&mut b, 0x210, 1);
        put(&mut b, 0x214, 2);
        put(&mut b, 0x218, 3);
        put(&mut b, 0x21c, 0x1040);
        put(&mut b, 0x220, 0x1048);
        put(&mut b, 0x224, 0x1054);
        b[0x230..0x238].copy_from_slice(b"Mock.DLL");
        put(&mut b, 0x240, 0x1240);
        put(&mut b, 0x244, 0x1080);
        put(&mut b, 0x248, 0x1060);
        put(&mut b, 0x24c, 0x1068);
        put(&mut b, 0x250, 0x1070);
        put(&mut b, 0x258, 1);
        b[0x260..0x265].copy_from_slice(b"Alias");
        b[0x268..0x26c].copy_from_slice(b"Echo");
        b[0x270..0x275].copy_from_slice(b"Other");
        b[0x280..0x28e].copy_from_slice(b"kernel32.Sleep");

        put(&mut b, DIR + 48, 0x1100);
        put(&mut b, DIR + 52, 28);
        let pdb = b"X:\\builder\\mock.pdb\0";
        put(&mut b, 0x30c, 2);
        put(&mut b, 0x310, (24 + pdb.len()) as u32);
        put(&mut b, 0x314, 0x1140);
        put(&mut b, 0x318, 0x340);
        b[0x340..0x344].copy_from_slice(b"RSDS");
        b[0x344..0x354].copy_from_slice(&GUID);
        put(&mut b, 0x354, 7);
        b[0x358..0x358 + pdb.len()].copy_from_slice(pdb);
        b
    }

    pub fn stripped_pe(wide: bool) -> Vec<u8> {
        let mut image = mock_pe();
        let name = r"X:\old\renamed.dbg";
        let data = if wide {
            u16::encode(name).into_iter().flat_map(u16::to_le_bytes).collect()
        } else {
            u8::encode(name)
        };
        image[0x97] |= 2;
        put(&mut image, 0x30c, 4);
        put(&mut image, 0x310, 12 + data.len() as u32);
        put(&mut image, 0x340, 1);
        put(&mut image, 0x344, 12 + data.len() as u32);
        put(&mut image, 0x348, u32::from(wide));
        image[0x34c..0x34c + data.len()].copy_from_slice(&data);
        image
    }

    pub fn separate_dbg() -> Vec<u8> {
        let mut dbg = vec![0u8; 256];
        dbg[..2].copy_from_slice(b"DI");
        put(&mut dbg, 4, 0x8664);
        put(&mut dbg, 8, 0x1304_5678);
        put(&mut dbg, 20, 0x2000);
        put(&mut dbg, 24, 1);
        put(&mut dbg, 28, 8);
        put(&mut dbg, 32, 28);
        dbg[48..88].copy_from_slice(&mock_pe()[SECTION..SECTION + 40]);
        dbg[88..92].copy_from_slice(b"Echo");
        put(&mut dbg, 96 + 12, 2);
        put(&mut dbg, 96 + 16, 33);
        put(&mut dbg, 96 + 24, 160);
        dbg[160..164].copy_from_slice(b"RSDS");
        dbg[164..180].copy_from_slice(&GUID);
        put(&mut dbg, 180, 7);
        dbg[184..193].copy_from_slice(b"mock.pdb\0");
        dbg
    }

    fn modules(process: HANDLE) -> Vec<SymModule> {
        sym_table().lock().unwrap().get(&proc_key(process)).unwrap().modules.clone()
    }

    // Odd address with canaries around a complete IMAGEHLP_MODULE64.
    unsafe fn details(process: HANDLE, base: u64) -> [u8; 1680] {
        let mut buf = [0xa5; 1682];
        put(&mut buf, 1, 1680);
        assert_eq!(SymGetModuleInfo64(process, base, buf.as_mut_ptr().add(1)), TRUE);
        assert_eq!((buf[0], buf[1681]), (0xa5, 0xa5));
        buf[1..1681].try_into().unwrap()
    }

    unsafe fn named_fields(process: HANDLE, name: &str) -> Option<[u8; 116]> {
        let mut out = [0xa5u8; 128];
        put(&mut out, 1, 88);
        put(&mut out, 81, 32);
        let ptr = out.as_mut_ptr().add(1);
        if SymFromName(process, u8::encode(name).as_ptr(), ptr) == FALSE {
            return None;
        }
        assert_eq!(out[0], 0xa5);
        assert_eq!(out[117], 0xa5);
        Some(out[1..117].try_into().unwrap())
    }

    unsafe fn named_info(process: HANDLE, name: &str) -> Option<(u64, u32)> {
        let out = named_fields(process, name)?;
        Some((u64::from_le_bytes(out[56..64].try_into().unwrap()), dword(&out, 40).unwrap()))
    }

    unsafe fn named(process: HANDLE, name: &str) -> Option<u64> {
        named_info(process, name).map(|(address, _)| address)
    }

    unsafe fn by_name(process: HANDLE, name: &str, base: u64, size: u32, flags: u32) -> u64 {
        SymLoadModuleEx(process, null_mut(), u8::encode(name).as_ptr(), null(), base, size, null_mut(), flags)
    }

    #[test]
    fn virtual_module_uses_logical_addresses_and_preserves_explicit_duplicates() {
        unsafe {
            let session = Session::new("");
            let h = session.handle();
            let mut odd = vec![0xa5];
            odd.extend(u16::encode(r"missing\Δelta.DLL").into_iter().flat_map(u16::to_le_bytes));
            let image = odd.as_ptr().add(1).cast();
            assert_eq!(
                SymLoadModuleExW(h, null_mut(), image, null(), BASE, 0x1000, null_mut(), SLMFLAG_VIRTUAL),
                BASE
            );
            assert_eq!(modules(h)[0].module_name, "δelta");
            assert_eq!(dword(&details(h, BASE), 32), Ok(SYM_VIRTUAL));
            teb::set_last_error(0xdead);
            assert_eq!(by_name(h, "unavailable", BASE, 1, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_SUCCESS);
            assert_eq!(modules(h)[0].size, 0x1000);

            let interior = BASE + 0x800;
            assert_eq!(by_name(h, "inner", interior, 0x100, SLMFLAG_VIRTUAL), interior);
            assert_eq!(modules(h).len(), 1);
            assert_eq!(modules(h)[0].base, interior);
            assert_eq!(by_name(h, "outer", BASE, 0x1000, SLMFLAG_VIRTUAL), BASE);
            assert_eq!(modules(h).len(), 2);
            assert!(modules(h).iter().any(|m| m.base == interior));
            let anonymous = BASE + 0x4000;
            assert_eq!(
                SymLoadModuleEx(
                    h,
                    null_mut(),
                    null(),
                    c"nickname".as_ptr().cast(),
                    anonymous,
                    0x100,
                    null_mut(),
                    SLMFLAG_VIRTUAL
                ),
                anonymous
            );
            let fields = details(h, anonymous);
            assert_eq!((fields[36], fields[68], fields[324]), (0, 0, 0));
        }
    }

    #[test]
    fn errors_leave_module_table_unchanged() {
        unsafe {
            let token = 0u8;
            let h = std::ptr::from_ref(&token).cast_mut().cast();
            assert_eq!(by_name(h, "virtual", BASE, 1, SLMFLAG_VIRTUAL), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            let f = Fixture::new();
            let session = Session::new(ROOT);
            let h = session.handle();
            let mut malformed = mock_pe();
            put(&mut malformed, 0x224, u32::MAX);
            f.file("bad.dll", &malformed);
            for (name, base, size, flags, error) in [
                ("virtual", 0, 10, SLMFLAG_VIRTUAL, err::ERROR_INVALID_PARAMETER),
                ("virtual", BASE, 0, SLMFLAG_VIRTUAL, err::ERROR_INVALID_PARAMETER),
                ("virtual", u64::MAX - 1, 3, SLMFLAG_VIRTUAL, err::ERROR_INVALID_PARAMETER),
                ("unsupported", BASE, 1, 2, err::ERROR_NOT_SUPPORTED),
                (r"M:\DbgPaths\absent.dll", BASE, 0, 0, err::ERROR_NO_MORE_FILES),
                (r"M:\DbgPaths\bad.dll", BASE, 0, 0, BAD_IMAGE),
            ] {
                assert_eq!(by_name(h, name, base, size, flags), 0);
                assert_eq!(teb::last_error(), error, "{name}");
            }
            assert_eq!(SymLoadModuleEx(h, INVALID_HANDLE_VALUE, null(), null(), BASE, 1, null_mut(), 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(SymLoadModuleEx(h, null_mut(), null(), null(), BASE, 1, h, SLMFLAG_VIRTUAL), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(modules(h).is_empty());
        }
    }

    #[test]
    fn pe_exports_are_checked_aliases_at_the_relocated_base() {
        let fixture = Fixture::new();
        let bytes = mock_pe();
        let (pe, timestamp, checksum) = parse_pe(&bytes).unwrap();
        assert_eq!((timestamp, checksum), (0x1304_5678, 0x7654_3210));
        assert_eq!(exports(&pe, 0x2000).unwrap(), [("Alias".into(), 0x1240), ("Echo".into(), 0x1240)]);
        assert!(exports(&pe, 0x1240).unwrap().is_empty());
        fixture.file("Mock.DLL", &bytes);
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            let path = r"M:\DbgPaths\missing\Mock.DLL";
            let base = BASE + 0x40000;
            assert_eq!(
                SymLoadModuleEx(
                    h,
                    null_mut(),
                    u8::encode(path).as_ptr(),
                    c"alt".as_ptr().cast(),
                    base,
                    0,
                    null_mut(),
                    0
                ),
                base
            );
            assert_eq!(modules(h)[0].size, 0x2000);
            assert_eq!(modules(h)[0].module_name, "mock");
            let fields = details(h, base);
            assert_eq!(dword(&fields, 20), Ok(timestamp));
            assert_eq!(dword(&fields, 24), Ok(checksum));
            assert_eq!(dword(&fields, 28), Ok(2));
            assert_eq!(dword(&fields, 32), Ok(SYM_EXPORT));
            assert_eq!(string(&fields[68..], 255), Ok(path));
            assert_eq!(string(&fields[324..], 255), Ok(r"M:\DbgPaths\Mock.DLL"));
            assert_eq!(named(h, "alt!Echo"), Some(base + 0x1240));
            assert_eq!(named(h, "mock!Alias"), Some(base + 0x1240));
            assert_eq!(named(h, "mock!Other"), None);
            let session = Session::new(ROOT);
            let h = session.handle();
            assert_eq!(by_name(h, path, 0, 0, SLMFLAG_NO_SYMBOLS), BASE);
            let fields = details(h, BASE);
            assert_eq!(dword(&fields, 32), Ok(0));
            assert_eq!(fields[580], 0);
            assert_eq!(fields[1624..1640], GUID);
            assert_eq!(dword(&fields, 1640), Ok(7));
            assert_eq!(named(h, "mock!Echo"), None);
            assert_eq!(by_name(h, path, 0, 0, 0), 0);
            assert_eq!(teb::last_error(), ERROR_INVALID_ADDRESS);
            SymSetOptions(SYMOPT_NO_PUBLICS);
            assert_eq!(by_name(h, path, base, 0, 0), base);
            assert_eq!(named(h, "mock!Echo"), None);
        }
    }

    #[test]
    fn codeview_requires_consistent_identities_and_backing_bytes() {
        let mut image = mock_pe();
        put(&mut image, DIR + 52, 56);
        image.copy_within(0x300..0x31c, 0x31c);
        let inspect = |bytes: &[u8]| {
            let (pe, _, _) = parse_pe(bytes)?;
            codeview(&pe).map(|r| r.map(|(_, id)| id.age))
        };
        assert_eq!(inspect(&image), Ok(Some(7)));
        image.copy_within(0x340..0x370, 0x380);
        put(&mut image, 0x31c + 24, 0x380);
        assert_eq!(inspect(&image), Err(BAD_IMAGE));
        put(&mut image, 0x31c + 20, 0x1180);
        assert_eq!(inspect(&image), Ok(Some(7)));
        put(&mut image, 0x394, 8);
        assert_eq!(inspect(&image), Err(err::ERROR_NOT_SUPPORTED));
        put(&mut image, 0x394, 7);
        put(&mut image, 0x31c + 20, 0);
        assert_eq!(inspect(&image), Ok(Some(7))); // raw debug data only
        image[0x398 + 11] = b'x'; // a different PDB leaf
        assert_eq!(inspect(&image), Err(err::ERROR_NOT_SUPPORTED));
        let mut image = mock_pe();
        put(&mut image, 0x84, 0x0002_8664);
        put(&mut image, OPTIONAL + 56, 0x3000);
        put(&mut image, SECTION + 40 + 12, 0x2000);
        put(&mut image, SECTION + 40 + 16, 0x100);
        put(&mut image, SECTION + 40 + 20, 0x300);
        assert!(matches!(parse_pe(&image), Err(BAD_IMAGE)));
    }

    #[test]
    fn stripped_images_use_the_file_identity_even_for_short_logical_ranges() {
        let f = Fixture::new();
        let dbg = "store/renamed.dbg/130456782000/renamed.dbg";
        let pdb = format!("store/mock.pdb/{}7/mock.pdb", "51".repeat(16));
        f.file(dbg, &separate_dbg());
        f.file(&pdb, &pdb_globals::tests::fixture());
        let name = join(ROOT, r"bin\Mock.DLL");
        unsafe {
            for wide in [false, true] {
                f.file("bin/Mock.DLL", &stripped_pe(wide));
                let session = Session::new(&format!(r"srv*{ROOT}\store"));
                let h = session.handle();
                SymSetOptions(SYMOPT_NO_PUBLICS);
                assert_eq!(by_name(h, &name, BASE, 0x1400, 0), BASE);
                let fields = details(h, BASE);
                assert_eq!(dword(&fields, 16), Ok(0x1400));
                assert_eq!(dword(&fields, 28), Ok(2));
                assert_eq!(dword(&fields, 32), Ok(SYM_PDB));
                assert_eq!(string(&fields[580..], 255).unwrap(), join(ROOT, &pdb.replace('/', "\\")));
                assert_eq!(&fields[1624..1640], &GUID);
                assert_eq!(dword(&fields, 1640), Ok(7));
                assert_eq!(dword(&fields, 1644), Ok(0));
                assert_eq!(dword(&fields, 1648), Ok(0));
                assert_eq!(named_info(h, "mock!Echo"), Some((BASE + 0x1240, 0x0800)));
            }
        }
    }

    #[test]
    fn stripped_image_chain_requires_timestamp_size_guid_and_age_even_in_loose_mode() {
        let f = Fixture::new();
        f.file("bin/Mock.DLL", &stripped_pe(false));
        let name = join(ROOT, r"bin\Mock.DLL");
        let load = |flags| unsafe {
            let session = Session::new(&join(ROOT, "store"));
            let h = session.handle();
            SymSetOptions(SYMOPT_LOAD_ANYTHING | flags);
            assert_eq!(by_name(h, &name, BASE, 0, 0), BASE);
            dword(&details(h, BASE), 32).unwrap()
        };
        f.file("store/mock.pdb", &pdb_globals::tests::fixture());
        assert_eq!(load(0), SYM_EXPORT);
        for field in [8, 20, 164, 180] {
            let mut dbg = separate_dbg();
            dbg[field] ^= 1;
            f.file("store/renamed.dbg", &dbg);
            assert_eq!(load(0), SYM_EXPORT, "accepted mismatched field {field}");
        }
        f.file("store/renamed.dbg", &[]);
        f.file("bin/renamed.dbg", &separate_dbg());
        assert_eq!(load(SYMOPT_IGNORE_IMAGEDIR), SYM_EXPORT);
        assert_eq!(load(0), SYM_PDB);
        // A matching identity with the wrong architecture does not hide
        // a usable later candidate.
        let mut wrong = separate_dbg();
        put(&mut wrong, 4, 0x14c);
        f.file("store/renamed.dbg", &wrong);
        assert_eq!(load(0), SYM_PDB);
    }

    #[test]
    fn unsupported_stripped_records_do_not_install_an_ambiguous_module() {
        let f = Fixture::new();
        let name = join(ROOT, r"bin\Mock.DLL");
        f.file("bin/Mock.DLL", &stripped_pe(true));
        f.file("store/mock.pdb", &pdb_globals::tests::fixture());
        unsafe {
            let session = Session::new(&join(ROOT, "store"));
            let h = session.handle();
            for kind in [2, 7, 8] {
                let mut dbg = separate_dbg();
                put(&mut dbg, 32, 56);
                dbg.copy_within(96..124, 124);
                put(&mut dbg, 124 + 12, kind);
                f.file("store/renamed.dbg", &dbg);
                assert_eq!(by_name(h, &name, BASE, 0, 0), 0);
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
                assert!(modules(h).is_empty());
            }
            f.file("store/renamed.dbg", &separate_dbg());
            let mut image = stripped_pe(true);
            put(&mut image, 0x344, u32::MAX);
            f.file("bin/Mock.DLL", &image);
            assert_eq!(by_name(h, &name, BASE, 0, 0), 0);
            assert_eq!(teb::last_error(), BAD_IMAGE);
            let mut image = stripped_pe(true);
            put(&mut image, 0x340, 2);
            f.file("bin/Mock.DLL", &image);
            assert_eq!(by_name(h, &name, BASE, 0, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let mut image = stripped_pe(false);
            put(&mut image, DIR + 52, 56);
            image.copy_within(0x300..0x31c, 0x31c);
            f.file("bin/Mock.DLL", &image);
            assert_eq!(by_name(h, &name, BASE, 0, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            let mut image = stripped_pe(true);
            put(&mut image, DIR + 52, 56);
            put(&mut image, 0x31c + 12, 8);
            put(&mut image, 0x31c + 16, 8);
            f.file("bin/Mock.DLL", &image);
            assert_eq!(by_name(h, &name, BASE, 0, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(modules(h).is_empty());
            assert_eq!(by_name(h, &name, BASE, 0, SLMFLAG_NO_SYMBOLS), BASE);
            assert_eq!(dword(&details(h, BASE), 32), Ok(0));
        }
    }

    #[test]
    fn gsi_file_static_data_and_nonreturning_procedures_expose_distinct_flags() {
        let fixture = Fixture::new();
        fixture.file("mock.pdb", &pdb_globals::tests::static_fixture());
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            assert_eq!(by_name(h, &join(ROOT, "mock.pdb"), BASE, 0x2000, 0), BASE);
            let function = named_fields(h, "mock!Echo").unwrap();
            assert_eq!(dword(&function, 40), Ok(0x0010_0800));
            assert_eq!(dword(&function, 72), Ok(5));
            let data = named_fields(h, "mock!SharedData").unwrap();
            assert_eq!(dword(&data, 4), Ok(0x74));
            assert_eq!(dword(&data, 28), Ok(4));
            assert_eq!(dword(&data, 40), Ok(0));
            assert_eq!(dword(&data, 72), Ok(7));
        }
    }

    #[test]
    fn gsi_typedef_resolves_through_the_type_table_without_adding_an_address() {
        use super::super::type_info::{SymGetTypeFromName, SymGetTypeInfo};
        let fixture = Fixture::new();
        fixture.file("mock.pdb", &pdb_globals::tests::alias_fixture());
        unsafe {
            for opts in [0, SYMOPT_NO_PUBLICS, SYMOPT_PUBLICS_ONLY] {
                let session = Session::new(ROOT);
                let h = session.handle();
                SymSetOptions(opts);
                assert_eq!(by_name(h, &join(ROOT, "mock.pdb"), BASE, 0x2000, 0), BASE);
                assert_eq!(named(h, "mock!Cache::ItemCount"), None);
                let mut raw = [0xa5u8; 118];
                put(&mut raw, 1, 88);
                put(&mut raw, 81, 32);
                let found =
                    SymGetTypeFromName(h, BASE, c"Cache::ItemCount".as_ptr().cast(), raw.as_mut_ptr().add(1));
                assert_eq!((raw[0], raw[117]), (0xa5, 0xa5));
                if opts == SYMOPT_PUBLICS_ONLY {
                    assert_eq!(found, FALSE);
                    continue;
                }
                assert_eq!(found, TRUE);
                let data = &raw[1..117];
                assert_eq!(dword(data, 28), Ok(4));
                assert_eq!(dword(data, 72), Ok(17)); // SymTagTypedef
                let id = dword(data, 4).unwrap();
                assert_eq!(dword(data, 24), Ok(id));
                let mut target = 0u32;
                assert_eq!(SymGetTypeInfo(h, BASE, id, 4, (&mut target as *mut u32).cast()), TRUE);
                assert_eq!(target, 0x22);
            }
        }
    }

    #[test]
    fn typed_pdb_symbols_expose_type_indexes_and_sizes_without_losing_pe_aliases() {
        let fixture = Fixture::new();
        fixture.file("Mock.DLL", &mock_pe());
        fixture.file("mock.pdb", &pdb_globals::tests::fixture());
        let image = join(ROOT, "Mock.DLL");
        unsafe {
            for flags in [0, SYMOPT_NO_PUBLICS, SYMOPT_PUBLICS_ONLY] {
                let session = Session::new(ROOT);
                let h = session.handle();
                SymSetOptions(flags);
                assert_eq!(by_name(h, &image, BASE, 0, 0), BASE);
                let fields = details(h, BASE);
                let exports = flags != SYMOPT_NO_PUBLICS;
                assert_eq!(dword(&fields, 28), Ok(if exports { 3 } else { 2 }));
                assert_eq!(dword(&fields, 32), Ok(SYM_PDB));
                assert_eq!(named_info(h, "mock!Alias"), exports.then_some((BASE + 0x1240, 0x0200)));
                if flags == SYMOPT_PUBLICS_ONLY {
                    assert_eq!(named_info(h, "mock!Echo"), Some((BASE + 0x1240, 0x0040_0000)));
                    assert_eq!(named_info(h, "mock!SharedData"), Some((BASE + 0x1258, 0)));
                    continue;
                }
                for (name, rva, size, flags, ty, tag) in [
                    ("mock!Echo", 0x1240, 16, 0x0800, 0x1001, 5),
                    ("mock!SharedData", 0x1258, 4, 0x0200_0000, 0x74, 7),
                ] {
                    let symbol = named_fields(h, name).unwrap();
                    assert_eq!(dword(&symbol, 4), Ok(ty));
                    assert_eq!(dword(&symbol, 28), Ok(size));
                    assert_eq!(dword(&symbol, 40), Ok(flags));
                    assert_eq!(u64::from_le_bytes(symbol[56..64].try_into().unwrap()), BASE + rva);
                    assert_eq!(dword(&symbol, 72), Ok(tag));
                }
            }
        }
    }

    #[test]
    fn indexed_pdb_publics_override_only_identical_exports_and_need_no_line_cache() {
        let fixture = Fixture::new();
        fixture.file("Mock.DLL", &mock_pe());
        fixture.file("mock.pdb", &pdb_publics::tests::fixture());
        let image = join(ROOT, "Mock.DLL");
        let pdb = join(ROOT, "mock.pdb");
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            assert_eq!(by_name(h, &image, BASE, 0, 0), BASE);
            let fields = details(h, BASE);
            assert_eq!(dword(&fields, 28), Ok(3)); // 2 publics and 1 distinct PE alias
            assert_eq!(dword(&fields, 32), Ok(SYM_PDB));
            assert_eq!(dword(&fields, 1652), Ok(0)); // no lines
            assert_eq!(named_info(h, "mock!SharedData"), Some((BASE + 0x1258, 0)));
            assert_eq!(named_info(h, "mock!Echo"), Some((BASE + 0x1240, 0x0040_0000)));
            assert_eq!(named_info(h, "mock!Alias"), Some((BASE + 0x1240, 0x0200)));

            let public_session = Session::new(ROOT);
            let h = public_session.handle();
            SymSetOptions(SYMOPT_PUBLICS_ONLY);
            assert_eq!(by_name(h, &pdb, BASE, 0x2000, 0), BASE);
            assert_eq!(named(h, "mock!Echo"), Some(BASE + 0x1240));
            assert_eq!(named(h, "mock!Alias"), None);
            assert_eq!(dword(&details(h, BASE), 28), Ok(2));
            SymSetOptions(SYMOPT_NO_PUBLICS);
            assert_eq!(by_name(h, &pdb, BASE + 0x10000, 0x2000, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
        }
    }

    #[test]
    fn pdb_search_honors_order_and_reports_deferred_and_mismatched_files() {
        let fixture = Fixture::new();
        fixture.file("image/Mock.DLL", &mock_pe());
        let mut unindexed = mock_pe();
        put(&mut unindexed, DIR + 48, 0);
        put(&mut unindexed, DIR + 52, 0);
        fixture.file("image/Unindexed.DLL", &unindexed);
        let wrong = build_minimal_pdb_with_id("wrong.cpp", 0x102, 40, GUID, 9);
        let exact = build_minimal_pdb_with_id("right.cpp", 0x112, 50, GUID, 7);
        fixture.file("store/mock.pdb", &wrong);
        fixture.file("store/Unindexed.pdb", &wrong);
        fixture.file("store/symbols/dll/mock.pdb", &exact);
        fixture.file("image/mock.pdb", &exact);
        let img = join(ROOT, r"image\Mock.DLL");
        let unindexed = join(ROOT, r"image\Unindexed.DLL");
        unsafe {
            let session = Session::new(&join(ROOT, "store"));
            let h = session.handle();
            SymSetOptions(SYMOPT_LOAD_ANYTHING | 4); // SYMOPT_DEFERRED_LOADS
            assert_eq!(by_name(h, &img, BASE, 0, 0), BASE);
            let deferred = details(h, BASE);
            assert_eq!(dword(&deferred, 32), Ok(5));
            assert_eq!((deferred[324], deferred[580]), (0, 0));
            assert_eq!(named(h, "mock!Echo"), Some(BASE + 0x1240));
            let resolved = details(h, BASE);
            assert_eq!(dword(&resolved, 32), Ok(SYM_PDB));
            assert!(string(&resolved[580..], 255)
                .unwrap()
                .eq_ignore_ascii_case(r"M:\DbgPaths\store\symbols\dll\mock.pdb"));
            assert_eq!(dword(&resolved, 1640), Ok(7));
            assert_eq!(dword(&resolved, 1644), Ok(0));

            // Explicit opt-in permits the first partial match. The adjacent
            // exact PDB is excluded by SYMOPT_IGNORE_IMAGEDIR.
            fixture.file("store/symbols/dll/mock.pdb", b"truncated");
            let second = BASE + 0x10000;
            SymSetOptions(SYMOPT_LOAD_ANYTHING | SYMOPT_IGNORE_IMAGEDIR);
            assert_eq!(by_name(h, &img, second, 0, 0), second);
            let loose = details(h, second);
            assert_eq!(dword(&loose, 32), Ok(SYM_PDB));
            assert_eq!(dword(&loose, 1640), Ok(9));
            assert_eq!(dword(&loose, 1644), Ok(1));
            let third = BASE + 0x20000;
            assert_eq!(by_name(h, &unindexed, third, 0, 0), third);
            assert_eq!(dword(&details(h, third), 1644), Ok(1));

            let last = BASE + 0x30000;
            SymSetOptions(SYMOPT_EXACT_SYMBOLS | SYMOPT_IGNORE_IMAGEDIR);
            assert_eq!(by_name(h, &img, last, 0, 0), last);
            let strict = details(h, last);
            assert_eq!(dword(&strict, 32), Ok(0));
            assert_eq!(strict[580], 0);
            assert_eq!(dword(&strict, 1640), Ok(7));
            assert_eq!(dword(&strict, 1644), Ok(0));
        }
    }

    #[test]
    fn disk_handle_is_borrowed_and_does_not_move_the_file_pointer() {
        let fixture = Fixture::new();
        fixture.file("Mock.DLL", &mock_pe());
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            let handle = file::create_file(&join(ROOT, "Mock.DLL"), 0x8000_0000, 3, 0).unwrap();
            assert_eq!(file::SetFilePointerEx(handle, 123, null_mut(), 0), TRUE);
            assert_eq!(SymLoadModuleEx(h, handle, null(), null(), 0, 0, null_mut(), 0), BASE);
            let mut cursor = -1;
            assert_eq!(file::SetFilePointerEx(handle, 0, &mut cursor, 1), TRUE);
            assert_eq!(cursor, 123);
            assert_eq!(CloseHandle(handle), TRUE);
            assert_eq!(named(h, "mock!Echo"), Some(BASE + 0x1240));
        }
    }

    #[test]
    fn synthetic_codeview_uses_only_the_copied_identity_and_matching_local_pdb() {
        let f = Fixture::new();
        let path = u16::encode(&join(ROOT, "logical.dll"));
        let mut payload = vec![0u8; 1 + 40];
        let cv = b"X:\\outside\\mock.pdb\0";
        put(&mut payload, 1, 40);
        put(&mut payload, 9, 24 + cv.len() as u32);
        put(&mut payload, 33, 0x1a2b_3c4d);
        put(&mut payload, 37, 0x2000);
        payload.extend_from_slice(b"RSDS");
        payload.extend_from_slice(&GUID);
        payload.extend_from_slice(&7u32.to_le_bytes());
        payload.extend_from_slice(cv);
        let mut header = [0u8; 25];
        put(&mut header, 1, 24);
        put(&mut header, 5, DBHHEADER_CVMISC);
        header[9..17].copy_from_slice(&(payload[1..].as_ptr() as usize).to_le_bytes());
        put(&mut header, 17, (payload.len() - 1) as u32);
        f.file("mock.pdb", &build_minimal_pdb_with_id("wrong.c", 0x110, 3, GUID, 8));
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            let data = header.as_mut_ptr().add(1).cast();
            let load = || SymLoadModuleExW(h, null_mut(), path.as_ptr(), null(), BASE, 0x2000, data, 0);
            SymSetOptions(SYMOPT_LOAD_ANYTHING);
            assert_eq!(load(), 0);
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            f.file("mock.pdb", &build_minimal_pdb_with_id("good.c", 0x110, 3, GUID, 7));
            let original = payload[41..].to_vec();
            payload[41..45].copy_from_slice(b"NB10");
            put(&mut payload, 49, 0x1122_3344);
            payload[57..66].copy_from_slice(b"mock.pdb\0");
            assert_eq!(load(), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            payload[41..].copy_from_slice(&original);
            // High halves of size_t fields cannot be ignored on Win64.
            payload[13] = 1;
            assert_eq!(load(), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            payload[13] = 0;
            payload[29] = 1;
            assert_eq!(load(), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            payload[29] = 0;
            put(&mut payload, 1, 39);
            assert_eq!(load(), 0);
            put(&mut payload, 1, 40);
            assert_eq!(load(), BASE);
            payload.fill(0xab);
            header.fill(0xcd);
            let fields = details(h, BASE);
            assert_eq!(dword(&fields, 20), Ok(0x1a2b_3c4d));
            assert_eq!(dword(&fields, 32), Ok(SYM_PDB));
            assert_eq!(string(&fields[580..], 255).unwrap(), join(ROOT, "mock.pdb"));
            assert_eq!(dword(&fields, 1640), Ok(7));
            assert_eq!(dword(&fields, 1644), Ok(0));
            assert!(local_file(&join(ROOT, "logical.dll")).is_err());
        }
    }

    #[test]
    fn direct_pdb_identity_rejects_mismatches_unknown_headers_and_bad_pointers() {
        let f = Fixture::new();
        f.file("mock.pdb", &build_minimal_pdb_with_id("file.cpp", 0x114, 28, GUID, 7));
        let path = u8::encode(&join(ROOT, "mock.pdb"));
        let mut payload = [0u8; 21];
        payload[1..17].copy_from_slice(&GUID);
        put(&mut payload, 17, 8);
        let mut header = [0u8; 24];
        put(&mut header, 0, 24);
        put(&mut header, 4, DBHHEADER_PDBGUID);
        header[8..16].copy_from_slice(&(payload[1..].as_ptr() as usize).to_le_bytes());
        put(&mut header, 16, 20);
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            SymSetOptions(SYMOPT_LOAD_ANYTHING);
            let load = |data| SymLoadModuleEx(h, null_mut(), path.as_ptr(), null(), BASE, 0x2000, data, 0);
            assert_eq!(load(std::ptr::dangling_mut()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            for (offset, value, expected) in [
                (0, 20, err::ERROR_INVALID_PARAMETER),
                (4, 1, err::ERROR_NOT_SUPPORTED),
                (16, 19, err::ERROR_INVALID_PARAMETER),
                (20, 1, err::ERROR_NOT_SUPPORTED),
            ] {
                let mut invalid = header;
                put(&mut invalid, offset, value);
                assert_eq!(load(invalid.as_mut_ptr().cast()), 0);
                assert_eq!(teb::last_error(), expected);
            }
            let mut invalid = header;
            invalid[8..16].fill(0xff);
            assert_eq!(load(invalid.as_mut_ptr().cast()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(load(header.as_mut_ptr().cast()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_DATA);
            put(&mut payload, 17, 7);
            payload[16] ^= 1;
            assert_eq!(load(header.as_mut_ptr().cast()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_DATA);
            assert!(modules(h).is_empty());
            payload[16] ^= 1;
            assert_eq!(load(header.as_mut_ptr().cast()), BASE);
            assert_eq!(&payload[1..17], &GUID);
            assert_eq!(dword(&details(h, BASE), 32), Ok(SYM_PDB));
        }
    }

    #[test]
    fn dbi_omap_exposes_only_confirmed_final_symbol_addresses() {
        let f = Fixture::new();
        f.file("mapped.pdb", &pdb_globals::tests::omap_fixture());
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            assert_eq!(by_name(h, &join(ROOT, "mapped.pdb"), BASE, 0x2000, 0), BASE);
            assert_eq!(named_info(h, "mapped!Echo"), Some((BASE + 0x1140, 0x800)));
            assert_eq!(named_info(h, "mapped!SharedData"), Some((BASE + 0x1448, 0x0200_0000)));
        }
    }

    #[test]
    fn an_unmapped_pdb_or_image_never_exposes_original_line_addresses() {
        let f = Fixture::new();
        let mut image = mock_pe();
        put(&mut image, DIR + 52, 56);
        put(&mut image, 0x31c + 12, 8); // IMAGE_DEBUG_TYPE_OMAP_FROM_SRC
        put(&mut image, 0x31c + 16, 8);
        put(&mut image, 0x31c + 24, 0x380);
        f.file("Mock.DLL", &image);
        let mut pdb = build_minimal_pdb_with_id("file.cpp", 0x108, 51, GUID, 7);
        f.file("mock.pdb", &pdb);
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            assert_eq!(by_name(h, &join(ROOT, "Mock.DLL"), BASE, 0, 0), BASE);
            assert_eq!(dword(&details(h, BASE), 32), Ok(SYM_EXPORT));
            assert!(sym_table().lock().unwrap()[&proc_key(h)].pdb_lines.is_empty());
            // The fixture stores DBI in block 4. Declare OMAP on a
            // C13-only PDB, even with the PSI reader disabled.
            let dbi = 4 * 4096;
            let debug = dbi + 64 + dword(&pdb, dbi + 24).unwrap() as usize;
            pdb[debug + 8..debug + 10].copy_from_slice(&4u16.to_le_bytes());
            f.file("mock.pdb", &pdb);
            for opts in [0, SYMOPT_NO_PUBLICS] {
                SymSetOptions(opts);
                assert_eq!(by_name(h, &join(ROOT, "mock.pdb"), BASE + 0x10000, 0x2000, 0), 0);
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            }
            assert_eq!(modules(h).len(), 1);
        }
    }

    #[test]
    fn a_local_store_beats_the_adjacent_pdb_only_with_an_exact_index() {
        let f = Fixture::new();
        let image = join(ROOT, r"image\Mock.DLL");
        let search = format!(r"srv*{ROOT}\store");
        let relative = format!("store/mo/mock.pdb/{}7/mock.pdb", "51".repeat(16));
        let path = join(ROOT, &relative.replace('/', "\\"));
        let valid = build_minimal_pdb_with_id("source.cpp", 0x104, 50, GUID, 7);
        let wrong = build_minimal_pdb_with_id("wrong.cpp", 0x110, 8, GUID, 8);
        f.file("image/Mock.DLL", &mock_pe());
        f.file("image/mock.pdb", &valid);
        f.file("store/index2.txt", b"");
        f.file(&relative, &wrong);
        unsafe {
            let session = Session::new(&search);
            let h = session.handle();
            SymSetOptions(SYMOPT_LOAD_ANYTHING);
            assert_eq!(by_name(h, &image, BASE, 0, 0), BASE);
            let adjacent = details(h, BASE);
            assert_eq!(string(&adjacent[580..], 255).unwrap(), join(ROOT, r"image\mock.pdb"));

            SymSetOptions(SYMOPT_LOAD_ANYTHING | SYMOPT_IGNORE_IMAGEDIR);
            let next = BASE + 0x10000;
            assert_eq!(by_name(h, &image, next, 0, 0), next);
            // No permissive matching inside a keyed store.
            assert_eq!(dword(&details(h, next), 32), Ok(SYM_EXPORT));
            f.file(&relative, &valid);
            SymSetOptions(0);
            let indexed = BASE + 0x20000;
            assert_eq!(by_name(h, &image, indexed, 0, 0), indexed);
            let info = details(h, indexed);
            assert_eq!(dword(&info, 32), Ok(SYM_PDB));
            assert_eq!(string(&info[580..], 255).unwrap(), path);
            assert_eq!(dword(&info, 1644), Ok(0));
        }
    }

    #[test]
    fn standalone_and_adjacent_pdb_require_an_identity_and_real_sections() {
        let fixture = Fixture::new();
        let mut pdb = build_minimal_pdb_with_id("file.cpp", 0x108, 51, GUID, 7);
        put(&mut pdb, 3 * 4096 + 8, !7); // DBI age 7 remains authoritative.
        fixture.file("Mock.DLL", &mock_pe());
        let mut wrong = build_minimal_pdb_with_id("wrong.cpp", 0x112, 88, GUID, 8);
        put(&mut wrong, 3 * 4096 + 8, 7);
        fixture.file("mock.pdb", &wrong);
        let img = join(ROOT, "Mock.DLL");
        let symbols = join(ROOT, "mock.pdb");
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            assert_eq!(by_name(h, &img, BASE, 0, 0), BASE);
            assert!(sym_table().lock().unwrap()[&proc_key(h)].pdb_lines.is_empty());
            fixture.file("mock.pdb", &pdb);
            let relocated = BASE + 0x10000;
            assert_eq!(by_name(h, &img, relocated, 0, 0), relocated);
            let direct = BASE + 0x20000;
            assert_eq!(by_name(h, &symbols, 0, 0x2000, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(by_name(h, &symbols, direct, 0x2000, 0), direct);
            let rows: Vec<_> = sym_table().lock().unwrap()[&proc_key(h)]
                .pdb_lines
                .iter()
                .filter_map(|(module, cache)| {
                    let line = cache.as_ref()?.lines.first()?;
                    Some((module.base, line.rva, line.line))
                })
                .collect();
            assert_eq!(rows.len(), 2);
            assert!(rows.contains(&(relocated, 0x1108, 51)));
            assert!(rows.contains(&(direct, 0x1108, 51)));
        }
        for offset in [32, 40, 44, 52, 4096, 2 * 4096 + 32, 3 * 4096, 4 * 4096 + 4] {
            let mut damaged = pdb.clone();
            put(&mut damaged, offset, u32::MAX);
            assert!(pdb_info(&damaged).is_err(), "accepted corrupt MSF at {offset}");
        }
    }

    #[test]
    fn truncated_sections_and_malformed_export_records_fail() {
        let bytes = mock_pe();
        for len in [0, 64, 120, 0x100, 0x1ff, 0x7ff] {
            assert!(parse_pe(&bytes[..len]).is_err());
        }
        for offset in [0x3c, 0x84, OPTIONAL + 60, OPTIONAL + 108, SECTION + 12, SECTION + 16, SECTION + 20] {
            let mut bad = bytes.clone();
            put(&mut bad, offset, u32::MAX);
            assert!(parse_pe(&bad).is_err(), "accepted corrupt PE header at {offset}");
        }
        for offset in [DIR, DIR + 4, 0x20c, 0x214, 0x218, 0x21c, 0x220, 0x224, 0x240, 0x248, 0x254] {
            let mut bad = bytes.clone();
            put(&mut bad, offset, u32::MAX);
            let (pe, _, _) = parse_pe(&bad).unwrap();
            assert!(exports(&pe, 0x2000).is_err(), "accepted corrupt export at {offset}");
        }
        for offset in [DIR + 48, DIR + 52, 0x310, 0x318] {
            let mut bad = bytes.clone();
            put(&mut bad, offset, u32::MAX);
            let (pe, _, _) = parse_pe(&bad).unwrap();
            assert!(codeview(&pe).is_err(), "accepted corrupt CodeView at {offset}");
        }
    }

    #[test]
    fn module_loader_registration_preserves_all_eight_parameters() {
        let ansi: unsafe extern "win64" fn(HANDLE, HANDLE, LPCSTR, LPCSTR, u64, u32, LPVOID, u32) -> u64 =
            SymLoadModuleEx;
        let wide: unsafe extern "win64" fn(HANDLE, HANDLE, LPCWSTR, LPCWSTR, u64, u32, LPVOID, u32) -> u64 =
            SymLoadModuleExW;
        assert_eq!(crate::lookup("dbghelp.dll", "SymLoadModuleEx"), Some(ansi as *const ()));
        assert_eq!(crate::lookup("dbghelp.dll", "SymLoadModuleExW"), Some(wide as *const ()));
    }
}
