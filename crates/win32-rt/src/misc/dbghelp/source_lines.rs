//! Offline PDB line lookup and enumeration. Adapted from Wine 12.0-rc2
//! dlls/dbghelp/{msc.c,pdb.c,source.c,symbol.c,dbghelp_private.h}, include/dbghelp.h.
//! Copyright 1993, 1996 Eric Youngdale, 1995 Alexandre Julliard,
//! 1999-2000 Ulrich Weigand, 2003-2009 Eric Pouech and 2004-2025 Eric
//! Pouech for CodeWeavers. LGPL-2.1-or-later.
//!
//! Microsoft DbgHelp documents the name and source-line queries that
//! Wine leaves unimplemented. This reader uses only C13 source records.
//! Inline sites must have a valid procedure scope and annotation range.

use super::{
    matching, paths_local::Unit, proc_key, sym_table, PdbLineCache, PdbLineEntry, SymModule,
    SymState, OPTIONS,
};
use crate::kernel32::memory::inaccessible;
use crate::strings::{self, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use std::mem::{offset_of, size_of};
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

// IMAGEHLP_LINE64.Key is opaque. Reserve nonoverlapping sequences so stale
// keys cannot name rows of a later PDB, even if an allocator reuses memory.
pub(super) fn reserve_keys(count: usize) -> Option<usize> {
    static NEXT_KEY: AtomicUsize = AtomicUsize::new(1);
    NEXT_KEY
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |start| {
            start.checked_add(count)
        })
        .ok()
}

// Each C13 subsection has its own declared byte count. Never truncate an
// oversized subsection to the remaining input and accept the partial body.
pub(super) fn subsection<'a>(data: &mut &'a [u8]) -> Option<(u32, &'a [u8])> {
    let kind = super::read_le_u32(data, 0)?;
    let len = super::read_le_u32(data, 4)? as usize;
    let body = data.get(8..8 + len)?;
    *data = data.get((8 + len + 3) & !3..)?;
    Some((kind, body))
}

pub(super) struct Checksums<'a> {
    data: &'a [u8],
    offsets: Vec<u32>,
}

impl<'a> Checksums<'a> {
    pub(super) fn parse(data: &'a [u8]) -> Option<Self> {
        let mut offsets = Vec::new();
        let mut pos = 0;
        while pos < data.len() {
            let size = *data.get(pos + 4)? as usize;
            let end = (pos + 6 + size + 3) & !3;
            if end > data.len() {
                return None;
            }
            offsets.try_reserve(1).ok()?;
            offsets.push(pos as u32);
            pos = end;
        }
        Some(Self { data, offsets })
    }

    // A file ID is the start of a checksum record, never a byte offset
    // into the checksum itself. Line blocks and inline sites share it.
    pub(super) fn name_offset(&self, id: usize) -> Option<u32> {
        self.offsets.binary_search(&u32::try_from(id).ok()?).ok()?;
        super::read_le_u32(self.data, id)
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = usize> + '_ {
        self.offsets.iter().map(|&id| id as usize)
    }
}

const SYMOPT_LOAD_LINES: DWORD = 0x10;
const ESLFLAG_FULLPATH: DWORD = 0x01;
const LINE_SIZE: DWORD = 40;
type LineResult<T> = Result<T, DWORD>;

// DBI's OMAP_FROM_SRC takes an RVA computed using SectionHdrOrig to
// the final image layout. OMAP_TO_SRC maps the final image back to the
// original layout. Deleted code has rvaTo == 0. Do not use unmapped
// bytes as if the optimizer had kept their original addresses.
#[derive(Clone, Copy)]
struct Entry {
    rva: u32,
    target: u32,
}

pub(super) struct Maps {
    from_src: Vec<Entry>,
    to_src: Vec<Entry>,
}

impl Maps {
    fn read(msf: &super::MsfFile<'_>, index: usize) -> Option<Vec<Entry>> {
        let data = msf.read_stream(index)?;
        if data.is_empty() || data.len() % 8 != 0 {
            return None;
        }
        let mut entries = Vec::new();
        entries.try_reserve_exact(data.len() / 8).ok()?;
        for bytes in data.chunks_exact(8) {
            entries.push(Entry {
                rva: super::read_le_u32(bytes, 0)?,
                target: super::read_le_u32(bytes, 4)?,
            });
        }
        if entries.windows(2).any(|e| e[0].rva >= e[1].rva) {
            return None;
        }
        Some(entries)
    }

    pub(super) fn sections(
        msf: &super::MsfFile<'_>,
        debug: &[u8],
        fallback: &[u32],
    ) -> Option<(Vec<u32>, Option<Self>)> {
        if debug.len() % 2 != 0 {
            return None;
        }
        let stream = |slot: usize| {
            super::read_le_u16(debug, 2 * slot)
                .filter(|&i| i != 0 && i != u16::MAX)
                .map(usize::from)
        };
        let (section_index, maps) = match (stream(3), stream(4), stream(10)) {
            (None, None, None) => (stream(5), None),
            (Some(to), Some(from), Some(orig))
                if to > 3 && from > 3 && orig > 3 && to != from && to != orig && from != orig =>
            {
                let maps = Self {
                    from_src: Self::read(msf, from)?,
                    to_src: Self::read(msf, to)?,
                };
                (Some(orig), Some(maps))
            }
            _ => return None,
        };
        let mut sections = Vec::new();
        if let Some(bytes) = section_index.and_then(|i| msf.read_stream(i)) {
            if bytes.len() % 40 != 0 || bytes.len() / 40 > u16::MAX as usize {
                return None;
            }
            sections.try_reserve_exact(bytes.len() / 40).ok()?;
            for header in bytes.chunks_exact(40) {
                sections.push(super::read_le_u32(header, 12)?);
            }
        }
        if sections.is_empty() {
            if maps.is_some() {
                return None;
            }
            sections.extend_from_slice(fallback);
        }
        Some((sections, maps))
    }

    // Split at every discontinuity in the sorted source coordinates,
    // including when a single C13 line crosses reordered basic blocks.
    fn pieces(
        entries: &[Entry],
        span: Range<u32>,
    ) -> impl Iterator<Item = (Entry, Range<u32>)> + '_ {
        let start = entries
            .partition_point(|e| e.rva <= span.start)
            .saturating_sub(1);
        let stop = entries.partition_point(|e| e.rva < span.end);
        (start..stop).map(move |i| {
            let lo = span.start.max(entries[i].rva);
            let hi = entries.get(i + 1).map_or(span.end, |e| span.end.min(e.rva));
            (entries[i], lo..hi)
        })
    }

    // A public or data symbol has one contiguous extent. Unlike line
    // records it cannot be split at a remapped or deleted basic block.
    pub(super) fn translate_range(&self, start: u32, end: u32) -> Option<Range<u32>> {
        if start == 0 || start >= end {
            return None;
        }
        let single = |entries: &[Entry], span: Range<u32>| {
            let (entry, covered) = Self::pieces(entries, span.clone()).next()?;
            if entry.target == 0 || covered != span {
                return None;
            }
            let lo = entry.target.checked_add(span.start - entry.rva)?;
            let hi = entry.target.checked_add(span.end - entry.rva)?;
            Some(lo..hi)
        };
        let image = single(&self.from_src, start..end)?;
        let original = single(&self.to_src, image.clone())?;
        (original == (start..end)).then_some(image)
    }

    // A reciprocal lookup identifies one canonical address. That is
    // sufficient for a line, but an inline trace also needs an unambiguous
    // caller. Count all target intervals touched by a procedure, including
    // folds which the reverse OMAP entry alone would conceal.
    pub(super) fn inline_mapper(
        &self,
        budget: usize,
    ) -> Option<impl Fn(Range<u32>) -> Option<Range<u32>> + '_> {
        fn unique(entries: &[Entry]) -> Option<impl Fn(&Range<u32>) -> bool> {
            let mut starts = Vec::new();
            let mut ends = Vec::new();
            starts.try_reserve_exact(entries.len()).ok()?;
            ends.try_reserve_exact(entries.len()).ok()?;
            for (i, entry) in entries.iter().enumerate() {
                if entry.target == 0 {
                    continue;
                }
                let next = entries.get(i + 1).map_or(u32::MAX, |next| next.rva);
                starts.push(entry.target);
                ends.push(entry.target.saturating_add(next - entry.rva));
            }
            starts.sort_unstable();
            ends.sort_unstable();
            Some(move |r: &Range<u32>| {
                let opened = starts.partition_point(|&s| s < r.end);
                let closed = ends.partition_point(|&e| e <= r.start);
                opened == closed + 1
            })
        }
        let entries = self.from_src.len().checked_add(self.to_src.len())?;
        if entries > budget / (2 * size_of::<u32>()) {
            return None;
        }
        let image_unique = unique(&self.from_src)?;
        let source_unique = unique(&self.to_src)?;
        Some(move |source: Range<u32>| {
            let image = self.translate_range(source.start, source.end)?;
            (image_unique(&image) && source_unique(&source)).then_some(image)
        })
    }

    pub(super) fn translate(
        &self,
        mut input: &[PdbLineEntry],
        bytes: usize,
    ) -> Option<Vec<PdbLineEntry>> {
        let mut out = Vec::new();
        let mut ranges: Vec<Range<u32>> = Vec::new();
        // Neither overlapping object records nor repeated destination
        // intervals may cause unbounded work or a product-sized result.
        let mut budget = bytes / 4;
        let max_rows = input.len().max(bytes / size_of::<PdbLineEntry>());
        while let Some(first) = input.first() {
            let count = input.partition_point(|r| r.rva == first.rva);
            let (group, rest) = input.split_at(count);
            input = rest;
            if group.iter().any(|r| r.end_rva != first.end_rva) {
                return None;
            }
            let end = input
                .first()
                .map_or(first.end_rva, |r| r.rva.min(first.end_rva));
            ranges.clear();
            for (entry, original) in Self::pieces(&self.from_src, first.rva..end) {
                if entry.target == 0 {
                    continue;
                }
                let start = entry.target.checked_add(original.start - entry.rva)?;
                let stop = entry.target.checked_add(original.end - entry.rva)?;
                for (back, final_range) in Self::pieces(&self.to_src, start..stop) {
                    budget = budget.checked_sub(1)?;
                    // Folded code may map many originals onto one address.
                    // Publish only ranges where the inverse agrees exactly.
                    if back.target == 0
                        || i64::from(back.target) - i64::from(back.rva)
                            != i64::from(entry.rva) - i64::from(entry.target)
                    {
                        continue;
                    }
                    if let Some(prev) = ranges.last_mut().filter(|r| r.end == final_range.start) {
                        prev.end = final_range.end;
                    } else {
                        if ranges.len() >= (max_rows - out.len()) / count {
                            return None;
                        }
                        ranges.try_reserve(1).ok()?;
                        ranges.push(final_range);
                    }
                }
            }
            out.try_reserve(count * ranges.len()).ok()?;
            for range in &ranges {
                for line in group {
                    out.push(PdbLineEntry {
                        rva: range.start,
                        end_rva: range.end,
                        ..line.clone()
                    });
                }
            }
        }
        out.sort_by_key(|r| r.rva);
        Some(out)
    }
}

fn status(result: LineResult<()>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(error) => {
            crate::teb::set_last_error(error);
            FALSE
        }
    }
}

pub(super) fn with_session<T>(
    process: HANDLE,
    action: impl FnOnce(&mut SymState) -> LineResult<T>,
) -> LineResult<T> {
    let mut sessions = sym_table().lock().unwrap();
    let state = sessions
        .get_mut(&proc_key(process))
        .ok_or(err::ERROR_INVALID_HANDLE)?;
    action(state)
}

trait LineUnit: Unit + Default {
    fn files(cache: &PdbLineCache) -> &[Box<[Self]>];
}

impl LineUnit for u8 {
    fn files(cache: &PdbLineCache) -> &[Box<[Self]>] {
        &cache.ansi_files
    }
}

impl LineUnit for u16 {
    fn files(cache: &PdbLineCache) -> &[Box<[Self]>] {
        &cache.wide_files
    }
}

pub(super) fn filename(cache: &PdbLineCache, index: usize) -> Option<&str> {
    let bytes = cache.ansi_files.get(index)?.strip_suffix(&[0])?;
    std::str::from_utf8(bytes).ok().filter(|s| !s.is_empty())
}

fn path_units(text: &str) -> impl Iterator<Item = u16> + '_ {
    text.encode_utf16()
        .map(|ch| if ch == b'\\' as u16 { b'/' as u16 } else { ch })
}

pub(super) fn path_match(name: &str, filter: &str, wildcard: bool, full: bool) -> bool {
    if filter.is_empty() {
        return true;
    }
    let candidate = if full || filter.contains(['/', '\\']) {
        name
    } else {
        name.rsplit(['/', '\\']).next().unwrap_or(name)
    };
    if wildcard {
        matching::matches(
            path_units(candidate).collect(),
            path_units(filter).collect(),
            FALSE,
        )
    } else {
        path_units(candidate)
            .map(strings::wupper)
            .eq(path_units(filter).map(strings::wupper))
    }
}

pub(super) fn module_match(
    state: &SymState,
    module: &SymModule,
    filter: &str,
    wildcard: bool,
) -> bool {
    if filter.is_empty() {
        return true;
    }
    if let Some(store) = state.records.get(&module.base) {
        // SymLoadModuleEx may supply an alias unrelated to the file stem.
        return super::symbols::matches_module(module, store, filter, wildcard)
            || path_match(&module.image_name, filter, wildcard, false);
    }
    [&module.module_name, &module.image_name]
        .into_iter()
        .any(|name| {
            path_match(name, filter, wildcard, false)
                || name.rsplit_once('.').is_some_and(|(stem, ext)| {
                    (ext.eq_ignore_ascii_case("dll") || ext.eq_ignore_ascii_case("exe"))
                        && path_match(stem, filter, wildcard, false)
                })
        })
}

fn at_address(state: &SymState, addr: u64) -> LineResult<&SymModule> {
    state
        .modules
        .iter()
        .find(|m| m.contains(addr))
        .ok_or(err::ERROR_MOD_NOT_FOUND)
}

pub(super) fn line_address(module: &SymModule, entry: &PdbLineEntry) -> LineResult<u64> {
    module
        .base
        .checked_add(entry.rva as u64)
        .filter(|&address| module.contains(address))
        .ok_or(err::ERROR_INVALID_ADDRESS)
}

pub(super) unsafe fn validate_line(line: *mut u8) -> LineResult<()> {
    if line.is_null()
        || inaccessible(line as usize, LINE_SIZE as usize, false).is_some()
        || inaccessible(line as usize, LINE_SIZE as usize, true).is_some()
        || line.cast::<DWORD>().read_unaligned() < LINE_SIZE
    {
        Err(err::ERROR_INVALID_PARAMETER)
    } else {
        Ok(())
    }
}

// Both IMAGEHLP_LINE64 variants are 40 bytes on Win64. The filename is
// owned by the session's cache and is valid until the module is unloaded.
unsafe fn write_line<C: LineUnit>(
    out: *mut u8,
    module: &SymModule,
    cache: &PdbLineCache,
    index: usize,
) -> LineResult<()> {
    let entry = cache.lines.get(index).ok_or(err::ERROR_INVALID_DATA)?;
    let address = line_address(module, entry)?;
    let file = C::files(cache)
        .get(entry.file_idx)
        .ok_or(err::ERROR_INVALID_DATA)?;
    let key = cache
        .key_base
        .checked_add(index)
        .ok_or(err::ERROR_INVALID_DATA)?;
    write_record(out, file, key, entry.line, address);
    Ok(())
}

unsafe fn write_record<C>(out: *mut u8, file: &[C], key: usize, line: DWORD, address: u64) {
    out.add(8).cast::<usize>().write_unaligned(key);
    out.add(16).cast::<DWORD>().write_unaligned(line);
    out.add(24)
        .cast::<*const C>()
        .write_unaligned(file.as_ptr());
    out.add(32).cast::<u64>().write_unaligned(address);
}

unsafe fn from_name<C: LineUnit>(
    process: HANDLE,
    module: *const C,
    file: *const C,
    number: DWORD,
    displacement: *mut LONG,
    out: *mut u8,
) -> LineResult<()> {
    validate_line(out)?;
    if displacement.is_null()
        || inaccessible(displacement as usize, size_of::<LONG>(), true).is_some()
        || number == 0
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let module = C::read(module, DEFAULT_MAX_STR_LEN)?;
    let file = C::read(file, DEFAULT_MAX_STR_LEN)?;
    with_session(process, |state| {
        let mut found_module = false;
        for i in 0..state.modules.len() {
            if !module_match(state, &state.modules[i], &module, false) {
                continue;
            }
            found_module = true;
            if OPTIONS.load(Ordering::Relaxed) & SYMOPT_LOAD_LINES == 0 {
                return Err(err::ERROR_INVALID_ADDRESS);
            }
            let current = state.modules[i].clone();
            let Some(cache) = state.line_cache(&current) else {
                continue;
            };
            // The table is RVA-sorted. Select the first exact source line,
            // retaining its start address rather than inventing a nearest hit.
            if let Some(index) = cache.lines.iter().position(|entry| {
                entry.line == number
                    && filename(&cache, entry.file_idx)
                        .is_some_and(|name| path_match(name, &file, false, false))
            }) {
                write_line::<C>(out, &current, &cache, index)?;
                displacement.write_unaligned(0);
                return Ok(());
            }
        }
        Err(if found_module {
            err::ERROR_NOT_FOUND
        } else {
            err::ERROR_MOD_NOT_FOUND
        })
    })
}

pub unsafe extern "win64" fn SymGetLineFromName64(
    process: HANDLE,
    module: LPCSTR,
    file: LPCSTR,
    number: DWORD,
    displacement: *mut LONG,
    out: *mut u8,
) -> BOOL {
    status(from_name(process, module, file, number, displacement, out))
}

pub unsafe extern "win64" fn SymGetLineFromNameW64(
    process: HANDLE,
    module: LPCWSTR,
    file: LPCWSTR,
    number: DWORD,
    displacement: *mut LONG,
    out: *mut u8,
) -> BOOL {
    status(from_name(process, module, file, number, displacement, out))
}

unsafe fn advance<C: LineUnit>(process: HANDLE, line: *mut u8, forward: bool) -> LineResult<()> {
    validate_line(line)?;
    let key = line.add(8).cast::<usize>().read_unaligned();
    let address = line.add(32).cast::<u64>().read_unaligned();
    with_session(process, |state| {
        let module = at_address(state, address)?;
        // A line returned by this session already has a cache. Do not reload
        // symbols in response to an arbitrary or stale guest key.
        let cache = state
            .pdb_lines
            .get(module)
            .and_then(Option::as_ref)
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        let mut index = key
            .checked_sub(cache.key_base)
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        let current = cache.lines.get(index).ok_or(err::ERROR_INVALID_PARAMETER)?;
        if line_address(module, current)? != address {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        // Wine's PDB iterator skips repeated addresses and stays in this
        // file block. The RVA sort can interleave rows from other files
        // in the same contribution, even between two rows in one block.
        // Mapped blocks may span several noncontiguous address ranges.
        loop {
            index = if forward {
                index.checked_add(1)
            } else {
                index.checked_sub(1)
            }
            .ok_or(err::ERROR_NO_MORE_ITEMS)?;
            let candidate = cache.lines.get(index).ok_or(err::ERROR_NO_MORE_ITEMS)?;
            if candidate.block_idx == current.block_idx && candidate.rva != current.rva {
                return write_line::<C>(line, module, cache, index);
            }
        }
    })
}

pub unsafe extern "win64" fn SymGetLineNext64(process: HANDLE, line: *mut u8) -> BOOL {
    status(advance::<u8>(process, line, true))
}

pub unsafe extern "win64" fn SymGetLineNextW64(process: HANDLE, line: *mut u8) -> BOOL {
    status(advance::<u16>(process, line, true))
}

pub unsafe extern "win64" fn SymGetLinePrev64(process: HANDLE, line: *mut u8) -> BOOL {
    status(advance::<u8>(process, line, false))
}

pub unsafe extern "win64" fn SymGetLinePrevW64(process: HANDLE, line: *mut u8) -> BOOL {
    status(advance::<u16>(process, line, false))
}

unsafe fn from_context<C: LineUnit>(
    process: HANDLE,
    address: u64,
    context: ULONG,
    base: u64,
    displacement: *mut DWORD,
    out: *mut u8,
) -> LineResult<()> {
    validate_line(out)?;
    if !displacement.is_null()
        && inaccessible(displacement as usize, size_of::<DWORD>(), true).is_some()
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // Wine IFC_MODE and INLINE_FRAME_CONTEXT_IGNORE.
    let inline = match context & 0xc000_0000 {
        0xc000_0000 | 0x8000_0000 => false,
        super::inline_sites::INLINE => true,
        _ => return Err(err::ERROR_INVALID_PARAMETER),
    };
    with_session(process, |state| {
        let module = at_address(state, address)?.clone();
        if base != 0 && base != module.base {
            return Err(err::ERROR_MOD_NOT_FOUND);
        }
        let cache = state
            .line_cache(&module)
            .ok_or(err::ERROR_INVALID_ADDRESS)?;
        let rva = (address - module.base) as u32;
        if inline {
            let row = cache.inline.line(rva, context)?;
            let name = C::files(&cache)
                .get(row.file_idx)
                .ok_or(err::ERROR_INVALID_DATA)?;
            let start = module
                .base
                .checked_add(u64::from(row.rva))
                .filter(|&addr| module.contains(addr) && addr <= address)
                .ok_or(err::ERROR_INVALID_ADDRESS)?;
            // Inline annotation rows are not ordinary line-table iterators.
            write_record(out, name, 0, row.line, start);
            if !displacement.is_null() {
                displacement.write_unaligned(rva - row.rva);
            }
            return Ok(());
        }
        let index = match cache.lines.binary_search_by_key(&rva, |line| line.rva) {
            Ok(i) => i,
            Err(0) => return Err(err::ERROR_INVALID_ADDRESS),
            Err(i) => i - 1,
        };
        if rva >= cache.lines[index].end_rva {
            return Err(err::ERROR_INVALID_ADDRESS);
        }
        write_line::<C>(out, &module, &cache, index)?;
        if !displacement.is_null() {
            displacement.write_unaligned(rva - cache.lines[index].rva);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn SymGetLineFromInlineContext(
    process: HANDLE,
    address: u64,
    context: ULONG,
    base: u64,
    displacement: *mut DWORD,
    out: *mut u8,
) -> BOOL {
    status(from_context::<u8>(
        process,
        address,
        context,
        base,
        displacement,
        out,
    ))
}

pub unsafe extern "win64" fn SymGetLineFromInlineContextW(
    process: HANDLE,
    address: u64,
    context: ULONG,
    base: u64,
    displacement: *mut DWORD,
    out: *mut u8,
) -> BOOL {
    status(from_context::<u16>(
        process,
        address,
        context,
        base,
        displacement,
        out,
    ))
}

#[repr(C)]
struct SourceFile<C> {
    base: u64,
    name: *mut C,
}

#[repr(C)]
struct SourceCodeInfo<C> {
    size: DWORD,
    key: usize,
    base: u64,
    object: [C; 261],
    file: [C; 261],
    number: DWORD,
    address: u64,
}

const _: () = {
    assert!(size_of::<SourceFile<u8>>() == 16);
    assert!(size_of::<SourceCodeInfo<u8>>() == 560);
    assert!(offset_of!(SourceCodeInfo<u8>, number) == 548);
    assert!(size_of::<SourceCodeInfo<u16>>() == 1080);
    assert!(offset_of!(SourceCodeInfo<u16>, number) == 1068);
};

unsafe fn visit<T>(callback: LPCVOID, record: &mut T, context: LPVOID) -> bool {
    let value = crate::call_guest8(
        callback as usize,
        record as *mut T as u64,
        context as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    value as BOOL != FALSE
}

unsafe fn enum_files<C: LineUnit>(
    process: HANDLE,
    base: u64,
    mask: *const C,
    callback: LPCVOID,
    context: LPVOID,
) -> LineResult<()> {
    if !super::callbacks::callable(callback) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mask = C::read(mask, DEFAULT_MAX_STR_LEN)?;
    let (module_filter, pattern) = if base != 0 {
        ("", mask.as_str())
    } else {
        match mask.split_once('!') {
            // Microsoft's !mod and Wine's module!file forms.
            Some(("", name)) if !name.contains(['*', '?']) => (name, ""),
            Some(pair) => pair,
            // No implicit SymSetContext scope is available.
            None => {
                log::warn!("SymEnumSourceFiles: no implicit SymSetContext scope is available");
                return Err(err::ERROR_NOT_SUPPORTED);
            }
        }
    };
    // Retain the caches across re-entrant unload/cleanup, but release the
    // session lock before calling any guest code.
    let snapshot = with_session(process, |state| {
        let mut matched = false;
        let mut caches = Vec::new();
        for i in 0..state.modules.len() {
            let module = &state.modules[i];
            if (base != 0 && !module.contains(base))
                || (base == 0 && !module_match(state, module, module_filter, true))
            {
                continue;
            }
            matched = true;
            let module = module.clone();
            if let Some(cache) = state
                .line_cache(&module)
                .filter(|c| !c.ansi_files.is_empty())
            {
                caches.push((module.base, cache));
            }
            if base != 0 {
                break;
            }
        }
        if !matched {
            return Err(err::ERROR_MOD_NOT_FOUND);
        }
        if caches.is_empty() {
            return Err(err::ERROR_INVALID_ADDRESS);
        }
        Ok(caches)
    })?;
    for (base, cache) in snapshot {
        for (index, name) in C::files(&cache).iter().enumerate() {
            if filename(&cache, index).is_some_and(|file| path_match(file, pattern, true, false)) {
                // SOURCEFILE exposes a mutable string. Do not let the
                // callback overwrite the shared PDB's filename.
                let mut copy = name.clone();
                let mut record = SourceFile {
                    base,
                    name: copy.as_mut_ptr(),
                };
                if !visit(callback, &mut record, context) {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn SymEnumSourceFiles(
    process: HANDLE,
    base: u64,
    mask: LPCSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    status(enum_files(process, base, mask, callback, context))
}

pub unsafe extern "win64" fn SymEnumSourceFilesW(
    process: HANDLE,
    base: u64,
    mask: LPCWSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    status(enum_files(process, base, mask, callback, context))
}

unsafe fn enum_lines<C: LineUnit>(
    process: HANDLE,
    base: u64,
    object: *const C,
    file: *const C,
    number: DWORD,
    flags: DWORD,
    callback: LPCVOID,
    context: LPVOID,
) -> LineResult<()> {
    if !super::callbacks::callable(callback) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if flags & !0x1f != 0 {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    // Only exact lines and FULLPATH are available from this table.
    if flags & !ESLFLAG_FULLPATH != 0 {
        log::warn!("SymEnumSourceLines: unsupported source selection flags {flags:#x}");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let object = C::read(object, DEFAULT_MAX_STR_LEN)?;
    let file = C::read(file, DEFAULT_MAX_STR_LEN)?;
    let snapshot = with_session(process, |state| {
        let module = at_address(state, base)?.clone();
        if OPTIONS.load(Ordering::Relaxed) & SYMOPT_LOAD_LINES == 0 {
            // SymEnumLines succeeds without callbacks when line loading is off.
            return Ok(None);
        }
        let cache = state
            .line_cache(&module)
            .filter(|c| !c.lines.is_empty())
            .ok_or(err::ERROR_INVALID_ADDRESS)?;
        Ok(Some((module, cache)))
    })?;
    let Some((module, cache)) = snapshot else {
        return Ok(());
    };

    // Match each distinct path once, even if it has thousands of rows.
    let files: Vec<_> = (0..cache.ansi_files.len())
        .map(|i| {
            filename(&cache, i)
                .is_some_and(|name| path_match(name, &file, true, flags & ESLFLAG_FULLPATH != 0))
        })
        .collect();
    let objects: Vec<_> = cache
        .objects
        .iter()
        .map(|name| path_match(name, &object, false, false).then(|| C::encode(name)))
        .collect();

    for (index, entry) in cache.lines.iter().enumerate() {
        if (number != 0 && entry.line != number) || !files[entry.file_idx] {
            continue;
        }
        let Some(object) = &objects[entry.obj_idx] else {
            continue;
        };
        let name = &C::files(&cache)[entry.file_idx];
        let mut record = SourceCodeInfo {
            size: size_of::<SourceCodeInfo<C>>() as DWORD,
            key: cache.key_base + index,
            base: module.base,
            object: [C::default(); 261],
            file: [C::default(); 261],
            number: entry.line,
            address: line_address(&module, entry)?,
        };
        if object.len() > record.object.len() {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        record.object[..object.len()].copy_from_slice(object);
        // The PDB reader leaves FileName empty when the NUL-terminated path
        // exceeds the fixed SRCCODEINFO array.
        if name.len() <= record.file.len() {
            record.file[..name.len()].copy_from_slice(name);
        }
        if !visit(callback, &mut record, context) {
            break;
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn SymEnumLines(
    process: HANDLE,
    base: u64,
    object: LPCSTR,
    file: LPCSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    status(enum_lines(
        process, base, object, file, 0, 0, callback, context,
    ))
}

pub unsafe extern "win64" fn SymEnumLinesW(
    process: HANDLE,
    base: u64,
    object: LPCWSTR,
    file: LPCWSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    status(enum_lines(
        process, base, object, file, 0, 0, callback, context,
    ))
}

pub unsafe extern "win64" fn SymEnumSourceLines(
    process: HANDLE,
    base: u64,
    object: LPCSTR,
    file: LPCSTR,
    number: DWORD,
    flags: DWORD,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    status(enum_lines(
        process, base, object, file, number, flags, callback, context,
    ))
}

pub unsafe extern "win64" fn SymEnumSourceLinesW(
    process: HANDLE,
    base: u64,
    object: LPCWSTR,
    file: LPCWSTR,
    number: DWORD,
    flags: DWORD,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    status(enum_lines(
        process, base, object, file, number, flags, callback, context,
    ))
}

#[cfg(test)]
mod tests {
    use super::super::{
        parse_pdb_line_cache, tests::build_minimal_pdb_with_id, MsfFile, SymCleanup,
        SymGetLineFromAddr64, SymInitialize, SymLoadModule64, SymUnloadModule64,
        DEBUG_S_FILECHKSMS, DEBUG_S_LINES,
    };
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::Arc;

    const BASE: u64 = 0x1_1234_0000;
    const SOURCE: &str = "src\\entry.cpp";
    const HEADER: &str = "inc\\π.hpp";

    fn fixture_records(records: &[u32]) -> PdbLineCache {
        let names = format!("{SOURCE}\0{HEADER}");
        let mut pdb = build_minimal_pdb_with_id(&names, 0x200, 10, [3; 16], 7);
        let msf = MsfFile::parse(&pdb).unwrap();
        let dbi = msf.streams[3].1[0] as usize * msf.block_size;
        let stream = msf.streams[6].1[0] as usize * msf.block_size;
        let directory = 2 * msf.block_size;
        let size = (records.len() * 4) as u32;
        // Preserve test.obj as the compiland, but place it in an archive.
        let archive = dbi + 64 + 64 + b"test.obj\0".len();
        pdb[archive..archive + 8].copy_from_slice(b"bndl.lib");
        pdb[directory + 28..directory + 32].copy_from_slice(&size.to_le_bytes());
        pdb[dbi + 108..dbi + 112].copy_from_slice(&size.to_le_bytes());
        for (bytes, word) in pdb[stream..].chunks_exact_mut(4).zip(records) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
        parse_pdb_line_cache(&pdb, &[], Some(([3; 16], 7))).unwrap()
    }

    fn fixture_cache(header_offset: u32) -> PdbLineCache {
        // Expand the in-memory MSF fixture to two file blocks. The middle
        // address maps to two source lines, a common optimized-code case.
        fixture_records(&[
            DEBUG_S_FILECHKSMS,
            16,
            1,
            0,
            SOURCE.len() as u32 + 2,
            0,
            DEBUG_S_LINES,
            76,
            0x200,
            1,
            0x100,
            0,
            4,
            44,
            0,
            10,
            0x10,
            12,
            0x10,
            13,
            0x20,
            20,
            8,
            1,
            20,
            header_offset,
            42,
        ])
    }

    #[test]
    fn symbol_omap_requires_one_exact_segment_in_both_directions() {
        let entry = |rva, target| Entry { rva, target };
        let maps = Maps {
            from_src: vec![
                entry(10, 100),
                entry(20, 110),
                entry(30, 0),
                entry(40, 100),
                entry(50, u32::MAX - 1),
            ],
            to_src: vec![entry(100, 10), entry(115, 25), entry(120, 0)],
        };
        assert_eq!(maps.translate_range(10, 20), Some(100..110));
        assert_eq!(maps.translate_range(21, 25), Some(111..115));
        assert_eq!(maps.translate_range(29, 30), Some(119..120));
        assert!(maps.inline_mapper(1).is_none());
        let map = maps.inline_mapper(1024).unwrap();
        // The reverse map names 10..20 but 40..50 also targets 100..110.
        assert_eq!(map(10..20), None);
        assert_eq!(map(21..25), Some(111..115));
        assert_eq!(map(29..30), Some(119..120));
        for (start, end) in [
            (9, 11),  // source has a missing prefix
            (19, 21), // source segment boundary
            (24, 26), // image segment boundary
            (30, 31), // deleted
            (40, 41), // folded with a different original
            (50, 52), // overflow
            (11, 11),
            (11, 10),
        ] {
            assert_eq!(maps.translate_range(start, end), None);
        }
    }

    #[test]
    fn truncated_c13_and_file_ids_inside_a_digest_are_rejected() {
        let original = build_minimal_pdb_with_id(SOURCE, 0x200, 10, [3; 16], 7);
        let msf = MsfFile::parse(&original).unwrap();
        let data = msf.streams[6].1[0] as usize * msf.block_size;
        for (offset, value) in [
            (4, 6u32), // truncated checksum record, including padding
            (12, 255), // checksum length extends into the next subsection
            (20, 33),  // oversized DEBUG_S_LINES
            (36, 4),   // file ID inside the previous record
            (44, 21),  // line block extends past its subsection
        ] {
            let mut pdb = original.clone();
            let start = data + offset;
            pdb[start..start + 4].copy_from_slice(&value.to_le_bytes());
            assert!(parse_pdb_line_cache(&pdb, &[], None).is_none());
        }
        let records = [
            1, 0, 0, 0, 4, 1, 42, 43, 44, 45, 0, 0, 66, 0, 0, 0, 0, 0, 0, 0,
        ];
        let checksums = Checksums::parse(&records).unwrap();
        assert_eq!(checksums.name_offset(0), Some(1));
        assert_eq!(checksums.name_offset(12), Some(66));
        assert_eq!(checksums.name_offset(8), None);
        assert_eq!(checksums.name_offset(20), None);
    }

    #[test]
    fn remapped_c13_addresses_are_never_reported_as_raw_rvas() {
        let mut pdb = build_minimal_pdb_with_id(SOURCE, 0x200, 10, [3; 16], 7);
        let msf = MsfFile::parse(&pdb).unwrap();
        let dbi = msf.streams[3].1[0] as usize * msf.block_size;
        let debug = dbi + msf.streams[3].0 - 12;
        for offset in [6, 8] {
            let id = debug + offset;
            pdb[id..id + 2].copy_from_slice(&5u16.to_le_bytes());
            assert!(parse_pdb_line_cache(&pdb, &[0x1000], None).is_none());
            pdb[id..id + 2].copy_from_slice(&0xffffu16.to_le_bytes());
            assert!(parse_pdb_line_cache(&pdb, &[], None).is_some());
        }
        pdb[dbi + 48..dbi + 52].copy_from_slice(&11u32.to_le_bytes());
        assert!(parse_pdb_line_cache(&pdb, &[0x1000], None).is_none());
    }

    fn mapped_pdb() -> Vec<u8> {
        let mut pdb = build_minimal_pdb_with_id(SOURCE, 0x200, 10, [3; 16], 7);
        let msf = MsfFile::parse(&pdb).unwrap();
        let block = msf.block_size;
        let dbi = msf.streams[3].1[0] as usize * block;
        let dbi_size = msf.streams[3].0;
        let module = msf.streams[6].1[0] as usize * block;
        let mut original = msf.read_stream(5).unwrap();
        original[12..16].copy_from_slice(&0x6000u32.to_le_bytes());
        let to = [
            0x2200u32, 0x6220, 0x2208, 0, 0x220c, 0x622c, 0x2220, 0, 0x2250, 0x6300, 0x2260, 0,
            0x2470, 0x6250, 0x2480, 0, 0x2800, 0x61f0, 0x2820, 0,
        ];
        let from = [
            0x61f0u32, 0x2800, 0x6210, 0, 0x6220, 0x2200, 0x6240, 0x2250, 0x6250, 0x2470, 0x6258,
            0x2478, 0x6260, 0,
        ];
        let write = |bytes: &mut [u8], start: usize, v: u32| {
            bytes[start..start + 4].copy_from_slice(&v.to_le_bytes());
        };
        let dir = 2 * block;
        // Add DBI debug slots 3, 4 and 10, pointing to new MSF streams.
        let debug = dbi + dbi_size - 12;
        pdb[debug + 12..debug + 22].fill(0xff);
        for (offset, stream) in [(6, 8u16), (8, 9), (20, 7)] {
            pdb[debug + offset..debug + offset + 2].copy_from_slice(&stream.to_le_bytes());
        }
        write(&mut pdb, dbi + 48, 22);
        write(&mut pdb, dir + 16, (dbi_size + 10) as u32);
        // The next line starts at the original RVA 0x6250.
        for (offset, value) in [(20, 40), (40, 2), (44, 28), (56, 0x50), (60, 11)] {
            write(&mut pdb, module + offset, value);
        }
        write(&mut pdb, dir + 28, 64);
        write(&mut pdb, dbi + 108, 64);
        write(&mut pdb, dir, 10);
        write(&mut pdb, 44, 76);
        pdb.copy_within(dir + 32..dir + 52, dir + 44);
        for (i, data) in [
            original,
            to.into_iter().flat_map(u32::to_le_bytes).collect(),
            from.into_iter().flat_map(u32::to_le_bytes).collect(),
        ]
        .into_iter()
        .enumerate()
        {
            let next = pdb.len() / block;
            write(&mut pdb, dir + 32 + 4 * i, data.len() as u32);
            write(&mut pdb, dir + 64 + 4 * i, next as u32);
            pdb.extend_from_slice(&data);
            pdb.resize((next + 1) * block, 0);
        }
        let count = pdb.len() / block;
        write(&mut pdb, 40, count as u32);
        pdb
    }

    #[test]
    fn remapped_lines_follow_both_maps_and_never_bridge_holes() {
        let original = mapped_pdb();
        let cache = parse_pdb_line_cache(&original, &[0x1000], Some(([3; 16], 7))).unwrap();
        assert_eq!(
            cache
                .lines
                .iter()
                .map(|r| (r.rva, r.end_rva, r.line))
                .collect::<Vec<_>>(),
            [
                (0x2200, 0x2208, 10),
                (0x220c, 0x2220, 10),
                (0x2470, 0x2480, 11),
                (0x2810, 0x2820, 10)
            ]
        );
        let fixture = Fixture::new(0x510e88);
        let process = fixture.process;
        with_session(process, |state| {
            let module = at_address(state, BASE)?.clone();
            state.pdb_lines.insert(module, Some(Arc::new(cache)));
            Ok(())
        })
        .unwrap();
        let mut bytes = [0xccu8; 42];
        unsafe {
            let line = bytes.as_mut_ptr().add(1);
            line.cast::<u32>().write_unaligned(LINE_SIZE);
            let mut disp = 0;
            for (rva, address, number) in [
                (0x2207, 0x2200, 10),
                (0x220c, 0x220c, 10),
                (0x247f, 0x2470, 11),
                (0x2817, 0x2810, 10),
            ] {
                assert_eq!(
                    SymGetLineFromAddr64(process, BASE + rva, &mut disp, line),
                    TRUE
                );
                assert_eq!(disp, (rva - address) as u32);
                assert_eq!(line.add(16).cast::<u32>().read_unaligned(), number);
                assert_eq!(line.add(32).cast::<u64>().read_unaligned(), BASE + address);
            }
            assert_eq!(SymGetLinePrev64(process, line), TRUE);
            assert_eq!(line.add(16).cast::<u32>().read_unaligned(), 11);
            let saved = bytes;
            for gap in [
                0x1200, 0x2208, 0x220b, 0x2220, 0x2250, 0x2480, 0x280f, 0x2820,
            ] {
                assert_eq!(
                    SymGetLineFromAddr64(process, BASE + gap, &mut disp, line),
                    FALSE
                );
                assert_eq!(bytes, saved);
            }
        }
        let msf = MsfFile::parse(&original).unwrap();
        let from = msf.streams[9].1[0] as usize * msf.block_size;
        let mut malformed = original.clone();
        malformed[from + 8..from + 12].copy_from_slice(&0x61f0u32.to_le_bytes());
        assert!(parse_pdb_line_cache(&malformed, &[], None).is_none());
        let mut overflow = original;
        overflow[from + 4..from + 8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_pdb_line_cache(&overflow, &[], None).is_none());
    }

    struct Fixture {
        process: HANDLE,
        old_options: DWORD,
    }

    impl Fixture {
        fn new(id: usize) -> Self {
            let process = id as HANDLE;
            let old_options = OPTIONS.fetch_or(SYMOPT_LOAD_LINES, Ordering::Relaxed);
            let fixture = Self {
                process,
                old_options,
            };
            unsafe {
                assert_eq!(SymInitialize(process, c"".as_ptr().cast(), FALSE), TRUE);
            }
            fixture.install();
            fixture
        }

        fn install(&self) {
            let cache = fixture_cache(0x30);
            assert_eq!(cache.lines.len(), 5);
            assert_eq!(cache.ansi_files.len(), 2);
            assert_eq!(cache.objects, ["test.obj"]);
            unsafe {
                assert_eq!(
                    SymLoadModule64(
                        self.process,
                        null_mut(),
                        c"Demo.dll".as_ptr().cast(),
                        c"Demo".as_ptr().cast(),
                        BASE,
                        0x3000
                    ),
                    BASE
                );
            }
            with_session(self.process, |state| {
                let module = at_address(state, BASE)?.clone();
                state.pdb_lines.insert(module, Some(Arc::new(cache)));
                Ok(())
            })
            .unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            OPTIONS.store(self.old_options, Ordering::Relaxed);
            sym_table().lock().unwrap().remove(&proc_key(self.process));
        }
    }

    #[test]
    fn exact_name_and_address_lines_support_next_prev_and_expiring_keys() {
        let fixture = Fixture::new(0x510e01);
        let process = fixture.process;
        let mut storage = [0xcccc_cccc_cccc_ccccu64; 6];
        let mut disp = [0xaaaa_aaaau32; 2];
        unsafe {
            let out = storage.as_mut_ptr().cast::<u8>().add(1);
            let displacement = disp.as_mut_ptr().cast::<u8>().add(1).cast::<LONG>();
            out.cast::<DWORD>().write_unaligned(LINE_SIZE);
            let key = out.add(8).cast::<usize>();
            let number = out.add(16).cast::<DWORD>();
            let name = out.add(24).cast::<LPCSTR>();
            let address = out.add(32).cast::<u64>();
            assert_eq!(
                SymGetLineFromName64(
                    process,
                    c"DEMO".as_ptr().cast(),
                    c"ENTRY.CPP".as_ptr().cast(),
                    10,
                    displacement,
                    out
                ),
                TRUE
            );
            assert_eq!(displacement.read_unaligned(), 0);
            assert_ne!(key.read_unaligned(), 0);
            assert_eq!(address.read_unaligned(), BASE + 0x1200);
            assert_eq!(strings::from_ansi(name.read_unaligned()), SOURCE);
            assert_eq!(SymGetLineNext64(process, out), TRUE);
            assert_eq!(number.read_unaligned(), 12);
            assert_eq!(SymGetLineNext64(process, out), TRUE);
            assert_eq!(number.read_unaligned(), 20);
            assert_eq!(SymGetLineNext64(process, out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_MORE_ITEMS);
            assert_eq!(address.read_unaligned(), BASE + 0x1220);
            assert_eq!(SymGetLinePrev64(process, out), TRUE);
            assert_eq!(number.read_unaligned(), 13);

            // The original address API must return keys usable here too.
            assert_eq!(
                SymGetLineFromAddr64(process, BASE + 0x1204, displacement.cast(), out),
                TRUE
            );
            assert_eq!(displacement.read_unaligned(), 4);
            assert_eq!(SymGetLineNext64(process, out), TRUE);
            assert_eq!(number.read_unaligned(), 12);

            let mut source = [0u16; 24];
            let wide = source.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            strings::write_wide_z(wide, 23, "SRC/entry.cpp");
            assert_eq!(
                SymGetLineFromNameW64(process, null(), wide, 20, displacement, out),
                TRUE
            );
            assert_eq!(SymGetLinePrevW64(process, out), TRUE);
            assert_eq!(number.read_unaligned(), 13);
            assert_eq!(SymGetLineNextW64(process, out), TRUE);
            assert_eq!(strings::from_wide(name.read_unaligned().cast()), SOURCE);
            assert_eq!(out.sub(1).read(), 0xcc);
            assert_eq!(out.add(40).read(), 0xcc);
            assert_eq!(displacement.cast::<u8>().add(4).read(), 0xaa);

            // A new cache at the same address has disjoint opaque keys.
            fixture.install();
            assert_eq!(SymGetLinePrevW64(process, out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            key.write_unaligned(usize::MAX);
            assert_eq!(SymGetLineNext64(process, out), FALSE);
        }
    }

    #[test]
    fn regular_frame_displacements_and_failures_preserve_output() {
        let fixture = Fixture::new(0x510e02);
        let process = fixture.process;
        unsafe {
            let mut line = [0u8; 40];
            let out = line.as_mut_ptr();
            out.cast::<DWORD>().write_unaligned(40);
            let mut disp = 0;
            assert_eq!(
                SymGetLineFromInlineContext(
                    process,
                    BASE + 0x1225,
                    0x8000_0000,
                    BASE,
                    &mut disp,
                    out
                ),
                TRUE
            );
            assert_eq!(disp, 5);
            assert_eq!(out.add(16).cast::<DWORD>().read_unaligned(), 20);
            assert_eq!(
                SymGetLineFromInlineContextW(process, BASE + 0x1237, DWORD::MAX, 0, &mut disp, out),
                TRUE
            );
            assert_eq!(disp, 7);
            assert_eq!(
                strings::from_wide(out.add(24).cast::<LPCWSTR>().read_unaligned()),
                HEADER
            );

            let original = line;
            // The contribution is [0x1200, 0x1300). The module extends
            // farther, but an address in that gap has no source record.
            assert_eq!(
                SymGetLineFromInlineContextW(process, BASE + 0x1300, DWORD::MAX, 0, &mut disp, out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            for (context, base, error) in [
                (0x4000_0000, BASE, err::ERROR_NOT_SUPPORTED),
                (0, BASE, err::ERROR_INVALID_PARAMETER),
                (DWORD::MAX, BASE + 0x1000, err::ERROR_MOD_NOT_FOUND),
            ] {
                assert_eq!(
                    SymGetLineFromInlineContext(
                        process,
                        BASE + 0x1225,
                        context,
                        base,
                        &mut disp,
                        out
                    ),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), error);
            }
            assert_eq!(disp, 7);
            let mut delta = -12;
            assert_eq!(
                SymGetLineFromName64(
                    process,
                    null(),
                    c"entry.cpp".as_ptr().cast(),
                    11,
                    &mut delta,
                    out
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_FOUND);
            assert_eq!(delta, -12);
            assert_eq!(
                SymGetLineFromName64(process, null(), null(), 10, null_mut(), out),
                FALSE
            );
            assert_eq!(SymGetLineNext64(process, null_mut()), FALSE);
            assert_eq!(line, original);
            out.cast::<DWORD>().write_unaligned(39);
            assert_eq!(SymGetLinePrevW64(process, out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[derive(Default)]
    struct Files {
        entries: Vec<(u64, String)>,
        wide: bool,
        stop: bool,
        unload: Option<HANDLE>,
        unloaded: BOOL,
    }

    unsafe extern "win64" fn record_file(record: *mut u8, context: LPVOID) -> BOOL {
        let log = &mut *context.cast::<Files>();
        let base = record.cast::<u64>().read_unaligned();
        let ptr = record.add(8).cast::<*mut u8>().read_unaligned();
        let name = if log.wide {
            strings::from_wide(ptr.cast())
        } else {
            strings::from_ansi(ptr)
        };
        log.entries.push((base, name));
        // A callback must not be able to corrupt the shared filename.
        ptr.write_unaligned(b'!');
        if let Some(process) = log.unload.take() {
            log.unloaded = SymUnloadModule64(process, base);
        }
        (!log.stop) as BOOL
    }

    #[test]
    fn offline_alias_and_interleaved_file_blocks_preserve_step_order() {
        use super::super::symbols::{install_module, ModuleInfo};

        let fixture = Fixture::new(0x510e05);
        let process = fixture.process;
        unsafe {
            assert_eq!(SymUnloadModule64(process, BASE), TRUE);
        }
        let module = SymModule {
            base: BASE,
            size: 0x3000,
            module_name: "demo".to_string(),
            image_name: "Demo.pdb".to_string(),
        };
        let info = ModuleInfo {
            alias: Some("Alias".to_string()),
            ..Default::default()
        };
        // The header row at +0x1218 sorts between the source rows at
        // +0x1210 and +0x1220, but it belongs to its own file block.
        assert_eq!(
            install_module(process, module, info, Vec::new(), Some(fixture_cache(0x18))),
            Ok(BASE)
        );
        let mut log = Files::default();
        let mut line = [0u8; 40];
        let mut disp = 0;
        unsafe {
            assert_eq!(
                SymEnumSourceFiles(
                    process,
                    0,
                    c"alias!*.hpp".as_ptr().cast(),
                    record_file as LPCVOID,
                    std::ptr::addr_of_mut!(log).cast()
                ),
                TRUE
            );
            assert_eq!(log.entries, [(BASE, HEADER.to_owned())]);
            let out = line.as_mut_ptr();
            out.cast::<DWORD>().write_unaligned(LINE_SIZE);
            assert_eq!(
                SymGetLineFromName64(
                    process,
                    c"ALIAS".as_ptr().cast(),
                    null(),
                    12,
                    &mut disp,
                    out
                ),
                TRUE
            );
            assert_eq!(SymGetLineNext64(process, out), TRUE);
            assert_eq!(out.add(16).cast::<DWORD>().read_unaligned(), 20);
            assert_eq!(SymGetLinePrev64(process, out), TRUE);
            assert_eq!(out.add(16).cast::<DWORD>().read_unaligned(), 13);
        }
    }

    #[test]
    fn source_files_include_unreferenced_headers_without_inventing_line_addresses() {
        let fixture = Fixture::new(0x510e89);
        let process = fixture.process;
        let mut records = vec![
            DEBUG_S_FILECHKSMS,
            24,
            1,
            0,
            1,
            0,
            SOURCE.len() as u32 + 2,
            0,
        ];
        for has_line in [false, true] {
            if has_line {
                records.extend([DEBUG_S_LINES, 32, 0x200, 1, 0x100, 0, 1, 20, 0, 10]);
            }
            let cache = fixture_records(&records);
            assert_eq!(cache.lines.len(), usize::from(has_line));
            with_session(process, |state| {
                let module = at_address(state, BASE)?.clone();
                state.pdb_lines.insert(module, Some(Arc::new(cache)));
                Ok(())
            })
            .unwrap();
            let mut log = Files {
                wide: true,
                ..Default::default()
            };
            let mut out = [0u8; 40];
            out[..4].copy_from_slice(&LINE_SIZE.to_le_bytes());
            let mut disp = 0;
            unsafe {
                assert_eq!(
                    SymEnumSourceFilesW(
                        process,
                        BASE,
                        null(),
                        record_file as LPCVOID,
                        std::ptr::addr_of_mut!(log).cast()
                    ),
                    TRUE
                );
                assert_eq!(
                    log.entries,
                    [(BASE, SOURCE.to_owned()), (BASE, HEADER.to_owned())]
                );
                assert_eq!(
                    SymGetLineFromAddr64(process, BASE + 0x1200, &mut disp, out.as_mut_ptr()),
                    has_line as BOOL
                );
                let name = strings::to_wide_z(HEADER);
                assert_eq!(
                    SymGetLineFromNameW64(
                        process,
                        null(),
                        name.as_ptr(),
                        10,
                        &mut 0,
                        out.as_mut_ptr()
                    ),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_FOUND);
            }
        }
    }

    #[test]
    fn inaccessible_source_callbacks_fail_before_dispatch() {
        let fixture = Fixture::new(0x510e8a);
        let handle = fixture.process;
        let bad = 1usize as LPCVOID;
        unsafe {
            assert_eq!(
                SymEnumSourceFiles(handle, BASE, null(), bad, null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                SymEnumLinesW(handle, BASE, null(), null(), bad, null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                SymEnumSourceLines(handle, BASE, null(), null(), 0, 0, bad, null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn file_masks_and_reentrant_unload_use_a_stable_snapshot() {
        let fixture = Fixture::new(0x510e03);
        let process = fixture.process;
        let mut log = Files {
            stop: true,
            ..Default::default()
        };
        let cb = record_file as LPCVOID;
        let user = std::ptr::addr_of_mut!(log).cast();
        unsafe {
            assert_eq!(
                SymEnumSourceFiles(process, 0, c"!demo".as_ptr().cast(), cb, user),
                TRUE
            );
            assert_eq!(log.entries, [(BASE, SOURCE.to_owned())]);
            log.wide = true;
            log.stop = false;
            log.entries.clear();
            let mask = strings::to_wide_z("DEMO!*.HPP");
            assert_eq!(
                SymEnumSourceFilesW(process, 0, mask.as_ptr(), cb, user),
                TRUE
            );
            assert_eq!(log.entries, [(BASE, HEADER.to_owned())]);
            log.entries.clear();
            log.unload = Some(process);
            assert_eq!(SymEnumSourceFilesW(process, BASE, null(), cb, user), TRUE);
            assert_eq!(log.unloaded, TRUE);
            assert_eq!(
                log.entries,
                [(BASE, SOURCE.to_owned()), (BASE, HEADER.to_owned())]
            );
            assert_eq!(SymEnumSourceFiles(process, BASE, null(), cb, user), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_MOD_NOT_FOUND);
            assert_eq!(SymEnumSourceFiles(process, 0, null(), cb, user), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        }
    }

    #[derive(Default)]
    struct Lines {
        // Size, opaque key, module, object, source path, line, virtual address.
        rows: Vec<(DWORD, usize, u64, String, String, DWORD, u64)>,
        stop: bool,
        cleanup: Option<HANDLE>,
        cleaned: BOOL,
    }

    unsafe extern "win64" fn record_line(record: *mut u8, context: LPVOID) -> BOOL {
        let log = &mut *context.cast::<Lines>();
        let size = record.cast::<DWORD>().read_unaligned();
        let key = record.add(8).cast::<usize>().read_unaligned();
        let base = record.add(16).cast::<u64>().read_unaligned();
        let (object, file, number, address) = match size {
            560 => (
                strings::read_ansi_z(record.add(24), 261),
                strings::read_ansi_z(record.add(285), 261),
                548,
                552,
            ),
            1080 => (
                strings::read_wide_z(record.add(24).cast(), 261),
                strings::read_wide_z(record.add(546).cast(), 261),
                1068,
                1072,
            ),
            _ => return FALSE,
        };
        let number = record.add(number).cast::<DWORD>().read_unaligned();
        let address = record.add(address).cast::<u64>().read_unaligned();
        log.rows
            .push((size, key, base, object, file, number, address));
        if let Some(process) = log.cleanup.take() {
            log.cleaned = SymCleanup(process);
        }
        (!log.stop) as BOOL
    }

    #[test]
    fn line_filters_flags_and_callback_layouts_work_across_reentrant_cleanup() {
        let fixture = Fixture::new(0x510e04);
        let process = fixture.process;
        let cb = record_line as LPCVOID;
        let mut log = Lines::default();
        let user = std::ptr::addr_of_mut!(log).cast();
        unsafe {
            OPTIONS.fetch_and(!SYMOPT_LOAD_LINES, Ordering::Relaxed);
            assert_eq!(SymEnumLines(process, BASE, null(), null(), cb, user), TRUE);
            assert!(log.rows.is_empty());
            OPTIONS.fetch_or(SYMOPT_LOAD_LINES, Ordering::Relaxed);
            assert_eq!(
                SymEnumLines(
                    process,
                    BASE,
                    c"other.obj".as_ptr().cast(),
                    null(),
                    cb,
                    user
                ),
                TRUE
            );
            assert!(log.rows.is_empty());
            assert_eq!(
                SymEnumLines(
                    process,
                    BASE,
                    c"TEST.OBJ".as_ptr().cast(),
                    c"*.CPP".as_ptr().cast(),
                    cb,
                    user
                ),
                TRUE
            );
            assert_eq!(
                log.rows.iter().map(|r| r.5).collect::<Vec<_>>(),
                [10, 12, 13, 20]
            );
            let (_, key, base, obj, src, _, address) = &log.rows[0];
            assert_ne!(*key, 0);
            assert_eq!(
                (*base, obj.as_str(), src.as_str(), *address),
                (BASE, "test.obj", SOURCE, BASE + 0x1200)
            );
            assert_eq!(log.rows[0].0, 560);
            log.rows.clear();
            log.stop = true;
            assert_eq!(SymEnumLinesW(process, BASE, null(), null(), cb, user), TRUE);
            assert_eq!(log.rows.len(), 1);
            assert_eq!(log.rows[0].0, 1080);
            assert_eq!(log.rows[0].4, SOURCE);
            log.rows.clear();
            log.stop = false;
            assert_eq!(
                SymEnumSourceLines(
                    process,
                    BASE,
                    null(),
                    c"entry.cpp".as_ptr().cast(),
                    20,
                    ESLFLAG_FULLPATH,
                    cb,
                    user
                ),
                TRUE
            );
            assert!(log.rows.is_empty());
            assert_eq!(
                SymEnumSourceLines(
                    process,
                    BASE,
                    null(),
                    c"SRC/*.cpp".as_ptr().cast(),
                    20,
                    ESLFLAG_FULLPATH,
                    cb,
                    user
                ),
                TRUE
            );
            assert_eq!(log.rows.len(), 1);
            assert_eq!(log.rows[0].5, 20);
            assert_eq!(log.rows[0].6, BASE + 0x1220);
            log.rows.clear();
            assert_eq!(
                SymEnumSourceLines(process, BASE, null(), null(), 0, 0x10, cb, user),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(
                SymEnumSourceLines(process, BASE, null(), null(), 0, 0x40, cb, user),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(
                SymEnumLines(process, BASE, null(), null(), null(), user),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(log.rows.is_empty());
            log.cleanup = Some(process);
            let obj = strings::to_wide_z("test.obj");
            assert_eq!(
                SymEnumSourceLinesW(process, BASE, obj.as_ptr(), null(), 0, 0, cb, user),
                TRUE
            );
            assert_eq!(log.cleaned, TRUE);
            assert_eq!(log.rows.len(), 5);
            assert_eq!(log.rows[4].4, HEADER);
            assert_eq!(SymEnumLines(process, BASE, null(), null(), cb, user), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn source_line_exports_are_typed_and_win64_aliases_share_addresses() {
        type Name<C> =
            unsafe extern "win64" fn(HANDLE, *const C, *const C, DWORD, *mut LONG, *mut u8) -> BOOL;
        type Step = unsafe extern "win64" fn(HANDLE, *mut u8) -> BOOL;
        type Inline =
            unsafe extern "win64" fn(HANDLE, u64, ULONG, u64, *mut DWORD, *mut u8) -> BOOL;
        type Files<C> = unsafe extern "win64" fn(HANDLE, u64, *const C, LPCVOID, LPVOID) -> BOOL;
        type Lines<C> =
            unsafe extern "win64" fn(HANDLE, u64, *const C, *const C, LPCVOID, LPVOID) -> BOOL;
        type Source<C> = unsafe extern "win64" fn(
            HANDLE,
            u64,
            *const C,
            *const C,
            DWORD,
            DWORD,
            LPCVOID,
            LPVOID,
        ) -> BOOL;
        macro_rules! typed {
            ($entry:ident, $sig:ty) => {{
                let address: $sig = $entry;
                (stringify!($entry), address as *const ())
            }};
        }
        for (name, address) in [
            typed!(SymGetLineFromName64, Name<u8>),
            typed!(SymGetLineFromNameW64, Name<u16>),
            typed!(SymGetLineNext64, Step),
            typed!(SymGetLinePrev64, Step),
            typed!(SymGetLineNextW64, Step),
            typed!(SymGetLinePrevW64, Step),
            typed!(SymGetLineFromInlineContext, Inline),
            typed!(SymGetLineFromInlineContextW, Inline),
            typed!(SymEnumSourceFiles, Files<u8>),
            typed!(SymEnumSourceFilesW, Files<u16>),
            typed!(SymEnumLines, Lines<u8>),
            typed!(SymEnumLinesW, Lines<u16>),
            typed!(SymEnumSourceLines, Source<u8>),
            typed!(SymEnumSourceLinesW, Source<u16>),
            ("SymGetLineFromName", SymGetLineFromName64 as *const ()),
            ("SymGetLineNext", SymGetLineNext64 as *const ()),
            ("SymGetLinePrev", SymGetLinePrev64 as *const ()),
        ] {
            assert_eq!(crate::lookup("dbghelp.dll", name), Some(address), "{name}");
        }
    }
}
