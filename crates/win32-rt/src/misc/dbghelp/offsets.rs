//! Sparse source line offsets for local PDBs. The ABI follows Wine
//! 12.0-rc2 include/dbghelp.h and Microsoft DbgHelp.h. Wine leaves
//! SymGetFileLineOffsets64 stubbed. Use the same C13 addresses and module
//! selection as SymGetLineFromName64, with no image-memory reads.

use super::paths_local::Unit;
use super::source_lines::{filename, line_address, module_match, path_match, with_session};
use super::{PdbLineCache, PdbLineEntry, SymModule, OPTIONS};
use crate::kernel32::memory::inaccessible;
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::*;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const SYMOPT_LOAD_LINES: DWORD = 0x10;
// Microsoft names LINE_ERROR without defining it in DbgHelp.h. Reserve
// ULONG(-1), outside the 24-bit C13 line-number range. Zero means no hits.
const LINE_ERROR: ULONG = ULONG::MAX;

struct Lines {
    module: SymModule,
    cache: Arc<PdbLineCache>,
    files: Vec<bool>,
}

impl Lines {
    fn entries(&self) -> impl DoubleEndedIterator<Item = &PdbLineEntry> {
        self.cache.lines.iter().filter(|e| e.line != 0 && self.files.get(e.file_idx) == Some(&true))
    }
}

fn matching_lines(process: HANDLE, module: &str, file: &str) -> Result<Vec<Lines>, DWORD> {
    with_session(process, |state| {
        let mut found = Vec::new();
        if OPTIONS.load(Ordering::Relaxed) & SYMOPT_LOAD_LINES == 0 {
            return Ok(found);
        }
        for current in &state.modules {
            if !module_match(state, current, module, false) {
                continue;
            }
            // File-backed modules have already been parsed by SymLoadModuleEx.
            // Also accept an existing legacy cache, but never start a process
            // memory read for a file-offset query.
            if let Some(store) = state.records.get_mut(&current.base) {
                store.resolve();
            }
            let Some(Some(cache)) = state.pdb_lines.get(current) else { continue };
            // Check each source name once, even if it has many line records.
            let files: Vec<_> = (0..cache.ansi_files.len())
                .map(|i| filename(cache, i).is_some_and(|s| path_match(s, file, false, false)))
                .collect();
            if files.contains(&true) {
                found.push(Lines { module: current.clone(), cache: Arc::clone(cache), files });
            }
        }
        Ok(found)
    })
}

unsafe fn offsets(
    process: HANDLE,
    module: LPCSTR,
    file: LPCSTR,
    buffer: *mut u64,
    capacity: ULONG,
) -> Result<ULONG, DWORD> {
    if capacity != 0 && buffer.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let module = u8::read(module, DEFAULT_MAX_STR_LEN)?;
    let file = u8::read(file, DEFAULT_MAX_STR_LEN)?;
    if file.is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let matches = matching_lines(process, &module, &file)?;
    // Return the highest source line, including lines past the caller's
    // capacity. A zero-capacity query only reports that number.
    let mut highest = 0;
    for group in &matches {
        for row in group.entries() {
            line_address(&group.module, row)?;
            highest = highest.max(row.line);
        }
    }
    let slots = highest.min(capacity);
    if slots == 0 {
        return Ok(highest);
    }
    let bytes = slots as usize * std::mem::size_of::<u64>();
    if inaccessible(buffer as usize, bytes, true).is_some() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // C13 rows are sorted by RVA. Reverse iteration retains the first
    // matching module and its lowest address for duplicate source lines,
    // without allocating a dense table or changing gaps in the guest array.
    for group in matches.iter().rev() {
        for row in group.entries().rev().filter(|e| e.line <= slots) {
            let address = line_address(&group.module, row)?;
            buffer.add((row.line - 1) as usize).write_unaligned(address);
        }
    }
    Ok(highest)
}

pub unsafe extern "win64" fn SymGetFileLineOffsets64(
    process: HANDLE,
    module: LPCSTR,
    file: LPCSTR,
    buffer: *mut u64,
    capacity: ULONG,
) -> ULONG {
    offsets(process, module, file, buffer, capacity).unwrap_or_else(|error| {
        crate::teb::set_last_error(error);
        LINE_ERROR
    })
}

#[cfg(test)]
mod tests {
    use super::super::{
        paths_local::{
            join,
            tests::{Fixture, Session, ROOT},
        },
        tests::build_minimal_pdb_with_id,
        SymLoadModuleEx, SymSetOptions,
    };
    use super::*;
    use crate::teb::last_error;
    use std::ptr::{null, null_mut};

    const BASE: u64 = 0x0000_04ce_0000_0000;
    const SOURCE: &str = r"C:\src\offsets.cpp";
    const GAP: u64 = 0xa5a5_a5a5_a5a5_a5a5;

    unsafe fn add(f: &Fixture, h: HANDLE, name: &str, alias: &str, base: u64, line: u32) {
        let pdb = build_minimal_pdb_with_id(SOURCE, 0x110, line, [0x58; 16], 7);
        f.file(name, &pdb);
        let path = u8::encode(&join(ROOT, name));
        let alias = u8::encode(alias);
        assert_eq!(
            SymLoadModuleEx(h, null_mut(), path.as_ptr(), alias.as_ptr(), base, 0x2000, null_mut(), 0),
            base
        );
    }

    #[test]
    fn exact_lines_have_one_based_slots_odd_output_and_untouched_gaps() {
        let f = Fixture::new();
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            SymSetOptions(SYMOPT_LOAD_LINES);
            add(&f, h, "first.pdb", "first_alias", BASE, 3);
            add(&f, h, "second.pdb", "next_alias", BASE + 0x10000, 6);
            add(&f, h, "third.pdb", "third_alias", BASE + 0x20000, 3);
            let file = u8::encode("OFFSETS.cpp");
            let mut odd = [0xa5u8; 8 * 6 + 2];
            let out = odd.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(SymGetFileLineOffsets64(h, null(), file.as_ptr(), null_mut(), 0), 6);
            assert_eq!(SymGetFileLineOffsets64(h, null(), file.as_ptr(), out, 5), 6);
            assert_eq!(out.add(2).read_unaligned(), BASE + 0x1110);
            assert_eq!(out.add(5).read_unaligned(), GAP);
            assert_eq!(SymGetFileLineOffsets64(h, null(), file.as_ptr(), out, 6), 6);
            assert_eq!(odd[0], 0xa5);
            assert_eq!(odd[8 * 6 + 1], 0xa5);
            for (index, wanted) in [GAP, GAP, BASE + 0x1110, GAP, GAP, BASE + 0x11110].iter().enumerate() {
                assert_eq!(out.add(index).read_unaligned(), *wanted);
            }

            let filter = u8::encode("FIRST_alias");
            let full = u8::encode("c:/src/Offsets.cpp");
            let mut items = [GAP; 6];
            assert_eq!(SymGetFileLineOffsets64(h, filter.as_ptr(), full.as_ptr(), items.as_mut_ptr(), 6), 3);
            assert_eq!(items, [GAP, GAP, BASE + 0x1110, GAP, GAP, GAP]);
            let third = u8::encode("third_alias");
            assert_eq!(SymGetFileLineOffsets64(h, third.as_ptr(), full.as_ptr(), items.as_mut_ptr(), 6), 3);
            assert_eq!(items, [GAP, GAP, BASE + 0x21110, GAP, GAP, GAP]);
            items.fill(GAP);
            for (filter, file) in [("absent", SOURCE), ("first.pdb", r"C:\other\offsets.cpp")] {
                assert_eq!(
                    SymGetFileLineOffsets64(
                        h,
                        u8::encode(filter).as_ptr(),
                        u8::encode(file).as_ptr(),
                        items.as_mut_ptr(),
                        6,
                    ),
                    0
                );
                assert_eq!(items, [GAP; 6]);
            }
        }
    }

    #[test]
    fn missing_information_is_distinct_from_failed_queries() {
        let f = Fixture::new();
        unsafe {
            let session = Session::new(ROOT);
            let h = session.handle();
            add(&f, h, "lines.pdb", "lines", BASE, 1);
            let name = u8::encode(SOURCE);
            let file = name.as_ptr();
            let mut item = GAP;
            // Session::new disables SYMOPT_LOAD_LINES.
            assert_eq!(SymGetFileLineOffsets64(h, null(), file, &mut item, 1), 0);
            SymSetOptions(SYMOPT_LOAD_LINES);
            assert_eq!(SymGetFileLineOffsets64(h, null(), null(), &mut item, 1), LINE_ERROR);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            for bad in [null_mut(), 1usize as *mut u64, usize::MAX as *mut u64] {
                assert_eq!(SymGetFileLineOffsets64(h, null(), file, bad, 1), LINE_ERROR);
                assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            }
            drop(session);
            assert_eq!(SymGetFileLineOffsets64(h, null(), file, &mut item, 1), LINE_ERROR);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(item, GAP);
        }
    }

    #[test]
    fn file_line_offsets_uses_the_win64_signature() {
        let proc: unsafe extern "win64" fn(HANDLE, LPCSTR, LPCSTR, *mut u64, ULONG) -> ULONG =
            SymGetFileLineOffsets64;
        assert_eq!(crate::lookup("dbghelp.dll", "SymGetFileLineOffsets64"), Some(proc as *const ()));
    }
}
