//! SymGetUnwindInfo (Wine 12 include/dbghelp.h and WinSDK DbgHelp.h).
//! AMD64 RUNTIME_FUNCTION and UNWIND_INFO follow Microsoft's x64 exception
//! handling specification. Return a single complete v1 or v2 record,
//! including even-slot padding and any CHAININFO triple. There is no size
//! field for language-specific handler data, so never guess its extent.

use super::{module_file::span, proc_key, sym_table};
use crate::kernel32::memory::inaccessible;
use crate::types::*;
use crate::unwind::{lookup_function_entry_no_callbacks, UNW_FLAG_CHAININFO};
use pe_image::consts::{IMAGE_DIRECTORY_ENTRY_EXCEPTION, IMAGE_FILE_MACHINE_AMD64};
use pe_image::{Pe, RuntimeFunction};
use std::collections::HashMap;

type Result<T> = std::result::Result<T, u32>;
const INVALID: u32 = err::ERROR_BAD_EXE_FORMAT;
const UNSUPPORTED: u32 = err::ERROR_NOT_SUPPORTED;
const MISSING: u32 = err::ERROR_NOT_FOUND;
const MAX_ENTRIES: usize = 512 * 1024;
const MAX_BYTES: usize = 16 * 1024 * 1024;

fn entry(bytes: &[u8]) -> RuntimeFunction {
    // A file record is always three little-endian DWORDs, even if
    // unaligned relative to the caller's memory.
    let read = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    RuntimeFunction {
        begin_rva: read(0),
        end_rva: read(4),
        unwind_rva: read(8),
    }
}

fn check_function(rf: RuntimeFunction, limit: u32) -> Result<()> {
    if rf.begin_rva >= rf.end_rva
        || rf.end_rva > limit
        || rf.unwind_rva & !1 == 0
        || rf.unwind_rva >= limit
        || rf.unwind_rva & 2 != 0
    {
        return Err(INVALID);
    }
    Ok(())
}

// The low bit in an AMD64 RUNTIME_FUNCTION denotes another record,
// unlike CHAININFO in the xdata itself. See Wine 12.0-rc2
// dlls/ntdll/unwind.c, copyright Alexandre Julliard and Martin Storsjö,
// LGPL-2.1-or-later. Validate each indirect triple and bound cycles.
fn indirect(
    mut rf: RuntimeFunction,
    limit: u32,
    mut read: impl FnMut(u32) -> Result<RuntimeFunction>,
) -> Result<RuntimeFunction> {
    let mut seen = [0; 16];
    let mut depth = 0;
    loop {
        check_function(rf, limit)?;
        if rf.unwind_rva & 1 == 0 {
            return Ok(rf);
        }
        let rva = rf.unwind_rva & !1;
        if limit - rva < 12 || depth == seen.len() || seen[..depth].contains(&rva) {
            return Err(INVALID);
        }
        seen[depth] = rva;
        depth += 1;
        rf = read(rva)?;
    }
}

fn length(header: &[u8]) -> Result<usize> {
    if !matches!(header[0] & 7, 1 | 2) {
        return Err(UNSUPPORTED);
    }
    let trailer = match u32::from(header[0] >> 3) {
        0 => 0,
        UNW_FLAG_CHAININFO => 12,
        1..=3 => return Err(UNSUPPORTED),
        _ => return Err(INVALID),
    };
    Ok(4 + ((usize::from(header[2]) + 1) & !1) * 2 + trailer)
}

// Version two has a separate prefix of UWOP_EPILOG slots. Its first
// entry encodes the common epilogue length and whether the final epilogue
// reaches the end. Further slots contain 12-bit distances from the end,
// with zero used as padding. These are not prologue instruction offsets.
// See LLVM lib/MC/MCWin64EH.cpp, Win64EH::UOP_Epilog emission.
fn epilogues(record: &[u8], count: usize) -> Result<(usize, u16)> {
    if record[0] & 7 != 2 || count == 0 || record[5] & 15 != 6 {
        return Ok((0, 0));
    }
    let size = u16::from(record[4]);
    let flags = record[5] >> 4;
    if size == 0 || flags > 1 {
        return Err(INVALID);
    }
    let mut previous = if flags == 1 { size } else { 0 };
    let mut slot = 1;
    while slot < count && record[5 + 2 * slot] & 15 == 6 {
        let offset = u16::from(record[4 + 2 * slot]) | (u16::from(record[5 + 2 * slot] >> 4) << 8);
        slot += 1;
        if offset == 0 {
            break;
        }
        if offset < size || offset <= previous {
            return Err(INVALID);
        }
        previous = offset;
    }
    if previous == 0 || slot % 2 != 0 {
        return Err(INVALID);
    }
    Ok((slot, previous))
}

// The minimum valid function size is checked on each use, since several
// functions of different lengths can refer to a single unwind record.
fn validate(record: &[u8], rf: RuntimeFunction, limit: u32) -> Result<u16> {
    if length(record)? != record.len()
        || record.len() > (limit - rf.unwind_rva) as usize
        || record[3] & 15 == 0 && record[3] != 0
    {
        return Err(INVALID);
    }
    let count = usize::from(record[2]);
    let (mut i, epilogue) = epilogues(record, count)?;
    let mut last = record[1];
    while i < count {
        let offset = record[4 + i * 2];
        let code = record[5 + i * 2];
        if offset > last {
            return Err(INVALID);
        }
        last = offset;
        i += match (code & 15, code >> 4) {
            (0 | 2, _) | (3, 0) | (10, 0..=1) => 1,
            (1, 0) | (4 | 8, _) => 2,
            (1, 1) | (5 | 9, _) => 3,
            _ => return Err(INVALID),
        };
    }
    if i != count {
        return Err(INVALID);
    }
    if u32::from(record[0] >> 3) == UNW_FLAG_CHAININFO {
        let primary = entry(&record[record.len() - 12..]);
        check_function(primary, limit)?;
        if primary.unwind_rva & 1 != 0 || primary.unwind_rva == rf.unwind_rva {
            return Err(INVALID);
        }
    }
    Ok(epilogue.max(u16::from(record[1])))
}

// The bounded arena needs a 32-bit offset and the largest possible record
// is 528 bytes. Keep per-function capture costs modest on large modules.
#[derive(Clone, Copy)]
struct Stored {
    offset: u32,
    length: u16,
    minimum: u16,
}

struct Slot {
    begin: u32,
    end: u32,
    bytes: Result<Stored>,
}

#[derive(Default)]
struct Table {
    slots: Vec<Slot>,
    bytes: Vec<u8>,
}

impl Table {
    fn capture(pe: &Pe<'_>, limit: u32) -> Result<Self> {
        let dir = pe.headers.dir(IMAGE_DIRECTORY_ENTRY_EXCEPTION);
        if dir.size == 0 && dir.rva == 0 {
            return Ok(Self::default());
        }
        if pe.headers.machine != IMAGE_FILE_MACHINE_AMD64 || dir.size as usize / 12 > MAX_ENTRIES {
            return Err(UNSUPPORTED);
        }
        if dir.rva < pe.headers.size_of_headers
            || dir.rva & 3 != 0
            || dir.size == 0
            || dir.size % 12 != 0
            || dir.rva.checked_add(dir.size).is_none_or(|end| end > limit)
        {
            return Err(INVALID);
        }
        let records = span(pe, dir.rva, dir.size as usize)?;
        let mut table = Self::default();
        let mut offsets = HashMap::<u32, Result<Stored>>::new();
        table
            .slots
            .try_reserve_exact(records.len() / 12)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        let mut end = 0;
        for raw in records.chunks_exact(12) {
            let rf = entry(raw);
            check_function(rf, limit)?;
            if rf.begin_rva < end {
                return Err(INVALID);
            }
            end = rf.end_rva;
            // Multiple functions can legitimately share the same xdata.
            // Keep a bounded snapshot in the session. An offline module's
            // base need not be mapped and the file can change after load.
            let bytes = indirect(rf, limit, |rva| {
                if rva < pe.headers.size_of_headers {
                    return Err(INVALID);
                }
                Ok(entry(span(pe, rva, 12)?))
            })
            .and_then(|function| {
                offsets
                    .try_reserve(1)
                    .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
                let stored = (*offsets.entry(function.unwind_rva).or_insert_with(|| {
                    if function.unwind_rva < pe.headers.size_of_headers {
                        return Err(INVALID);
                    }
                    let len = length(span(pe, function.unwind_rva, 4)?)?;
                    let raw = span(pe, function.unwind_rva, len)?;
                    let minimum = validate(raw, function, limit)?;
                    let start = table.bytes.len();
                    if start + len > MAX_BYTES {
                        return Err(UNSUPPORTED);
                    }
                    table
                        .bytes
                        .try_reserve(len)
                        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
                    table.bytes.extend_from_slice(raw);
                    Ok(Stored {
                        offset: start as u32,
                        length: len as u16,
                        minimum,
                    })
                }))?;
                if u32::from(stored.minimum) > function.end_rva - function.begin_rva {
                    return Err(INVALID);
                }
                Ok(stored)
            });
            table.slots.push(Slot {
                begin: rf.begin_rva,
                end,
                bytes,
            });
        }
        Ok(table)
    }

    fn get(&self, rva: u32) -> Result<Vec<u8>> {
        let i = self.slots.partition_point(|slot| slot.end <= rva);
        let slot = self
            .slots
            .get(i)
            .filter(|slot| slot.begin <= rva)
            .ok_or(MISSING)?;
        let record = slot.bytes?;
        let start = record.offset as usize;
        Ok(self.bytes[start..start + record.length as usize].to_vec())
    }
}

#[derive(Default)]
pub(super) struct Catalog(Option<Result<Table>>);

impl Catalog {
    pub(super) fn capture(pe: &Pe<'_>, size: u32) -> Self {
        Self(Some(Table::capture(pe, size.min(pe.headers.size_of_image))))
    }

    pub(super) fn get(&self, rva: u32) -> Result<Vec<u8>> {
        self.0
            .as_ref()
            .ok_or(MISSING)?
            .as_ref()
            .map_err(|err| *err)?
            .get(rva)
    }
}

fn live(pc: u64, base: u64, limit: u32) -> Result<Vec<u8>> {
    let (owner, rf) = lookup_function_entry_no_callbacks(pc).ok_or(MISSING)?;
    if owner != base {
        return Err(MISSING);
    }
    let read = |rva: u32, bytes: &mut [u8]| {
        let address = base.checked_add(u64::from(rva)).ok_or(INVALID)?;
        if bytes.len() > (limit - rva) as usize
            || inaccessible(address as usize, bytes.len(), false).is_some()
            || !crate::crash::safe_read(address, bytes)
        {
            return Err(INVALID);
        }
        Ok(())
    };
    let rf = indirect(rf, limit, |rva| {
        let mut raw = [0; 12];
        read(rva, &mut raw)?;
        Ok(entry(&raw))
    })?;
    let mut header = [0; 4];
    read(rf.unwind_rva, &mut header)?;
    let mut record = vec![0; length(&header)?];
    read(rf.unwind_rva, &mut record)?;
    if u32::from(validate(&record, rf, limit)?) > rf.end_rva - rf.begin_rva {
        return Err(INVALID);
    }
    Ok(record)
}

fn lookup(process: HANDLE, pc: u64) -> Result<Vec<u8>> {
    let (base, size) = {
        let sessions = sym_table().lock().unwrap_or_else(|e| e.into_inner());
        let session = sessions
            .get(&proc_key(process))
            .ok_or(err::ERROR_INVALID_HANDLE)?;
        let module = session
            .modules
            .iter()
            .find(|m| m.contains(pc))
            .ok_or(MISSING)?;
        if let Some(store) = session.records.get(&module.base) {
            if let Some(record) = store.unwind((pc - module.base) as u32) {
                return record;
            }
        }
        (module.base, module.size)
    };
    live(pc, base, size)
}

unsafe fn copy(process: HANDLE, address: u64, buffer: *mut u8, size: *mut u32) -> Result<()> {
    let len = size as usize;
    if size.is_null()
        || inaccessible(len, 4, false).is_some()
        || inaccessible(len, 4, true).is_some()
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let record = lookup(process, address)?;
    let needed = record.len() as u32;
    if !buffer.is_null() {
        if size.read_unaligned() < needed {
            size.write_unaligned(needed);
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        let dst = buffer as usize;
        if inaccessible(dst, record.len(), true).is_some()
            || (dst < len + 4 && dst + record.len() > len)
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        std::ptr::copy_nonoverlapping(record.as_ptr(), buffer, record.len());
    }
    // The SDK marks Buffer optional and Size in/out. Null asks for size.
    size.write_unaligned(needed);
    Ok(())
}

pub unsafe extern "win64" fn SymGetUnwindInfo(
    process: HANDLE,
    address: u64,
    buffer: *mut u8,
    size: *mut u32,
) -> BOOL {
    match copy(process, address, buffer, size) {
        Ok(()) => TRUE,
        Err(error) => {
            crate::teb::set_last_error(error);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::dbghelp::{
        module_file::tests::mock_pe,
        paths_local::{
            join,
            tests::{Fixture, Session, ROOT},
            Unit,
        },
        SymLoadModule64, SymLoadModuleEx, SymUnloadModule64,
    };
    use crate::unwind::{RtlAddFunctionTable, RtlDeleteFunctionTable};
    use std::ptr::{null, null_mut};

    const BASE: u64 = 0x1_8090_0000;
    const INFO: [u8; 8] = [1, 4, 1, 0, 4, 0x32, 0xab, 0xcd];

    fn triple(start: u32, end: u32, rva: u32) -> [u8; 12] {
        let mut data = [0; 12];
        data[..4].copy_from_slice(&start.to_le_bytes());
        data[4..8].copy_from_slice(&end.to_le_bytes());
        data[8..].copy_from_slice(&rva.to_le_bytes());
        data
    }

    fn fixture() -> Vec<u8> {
        let mut pe = mock_pe();
        let dir = 0x98 + 112 + 3 * 8;
        pe[dir..dir + 4].copy_from_slice(&0x1400u32.to_le_bytes());
        pe[dir + 4..dir + 8].copy_from_slice(&36u32.to_le_bytes());
        let primary = triple(0x1240, 0x1260, 0x1500);
        pe[0x600..0x60c].copy_from_slice(&primary);
        pe[0x60c..0x618].copy_from_slice(&triple(0x1270, 0x1290, 0x1510));
        pe[0x618..0x624].copy_from_slice(&triple(0x1290, 0x12a0, 0x1520));
        pe[0x700..0x708].copy_from_slice(&INFO);
        pe[0x710..0x714].copy_from_slice(&[0x21, 0, 0, 0]);
        pe[0x714..0x720].copy_from_slice(&primary);
        pe[0x720..0x724].copy_from_slice(&[9, 0, 0, 0]);
        pe
    }

    #[test]
    fn offline_queries_keep_the_loaded_snapshot_and_copy_one_record_only() {
        let bytes = fixture();
        let f = Fixture::new();
        f.file("table.dll", &bytes);
        let name = u8::encode(&join(ROOT, "table.dll"));
        unsafe {
            let session = Session::new("");
            let h = session.handle();
            assert_eq!(
                SymLoadModuleEx(h, null_mut(), name.as_ptr(), null(), BASE, 0, null_mut(), 0),
                BASE
            );
            f.file("table.dll", &[]);
            let mut len = [0xa5u8; 6];
            let size = len.as_mut_ptr().add(1).cast::<u32>();
            let mut buf = [0x77u8; 24];
            let out = buf.as_mut_ptr().add(1);
            let pc = BASE + 0x1240;
            assert_eq!(SymGetUnwindInfo(h, pc, null_mut(), size), TRUE);
            assert_eq!(size.read_unaligned(), 8);
            size.write_unaligned(7);
            assert_eq!(SymGetUnwindInfo(h, pc, out, size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size.read_unaligned(), 8);
            assert_eq!(buf, [0x77; 24]);
            assert_eq!(SymGetUnwindInfo(h, pc + 31, out, size), TRUE);
            assert_eq!(&buf[1..9], &INFO);
            assert_eq!((buf[0], buf[9], len[0], len[5]), (0x77, 0x77, 0xa5, 0xa5));
            size.write_unaligned(20);
            assert_eq!(SymGetUnwindInfo(h, BASE + 0x1270, out, size), TRUE);
            assert_eq!(size.read_unaligned(), 16);
            assert_eq!(&buf[1..17], &bytes[0x710..0x720]);
            assert_eq!(buf[17], 0x77);
            let before = buf;
            assert_eq!(SymGetUnwindInfo(h, BASE + 0x1290, out, size), FALSE);
            assert_eq!(crate::teb::last_error(), UNSUPPORTED);
            assert_eq!(SymGetUnwindInfo(h, pc + 32, out, size), FALSE);
            assert_eq!(SymGetUnwindInfo(h, pc, out, null_mut()), FALSE);
            assert_eq!(SymGetUnwindInfo(h, pc, out, out.cast()), FALSE);
            assert_eq!(SymGetUnwindInfo(h, pc, 1usize as *mut u8, size), FALSE);
            assert_eq!(SymUnloadModule64(h, BASE), TRUE);
            assert_eq!(SymGetUnwindInfo(h, pc, out, size), FALSE);
            assert_eq!(buf, before);
            assert_eq!(size.read_unaligned(), 16);
        }
    }

    #[test]
    fn version_two_offsets_and_indirect_function_entries_are_bounded() {
        let get = |bytes: &[u8], address| {
            Catalog::capture(&Pe::parse(bytes).unwrap(), 0x2000).get(address)
        };
        let mut bytes = fixture();
        let v2 = [2, 4, 3, 0, 5, 0x16, 24, 6, 4, 0x32, 0, 0];
        bytes[0x700..0x70c].copy_from_slice(&v2);
        assert_eq!(get(&bytes, 0x1241), Ok(v2.to_vec()));

        // Sharing xdata does not imply an identical function length.
        bytes[0x620..0x624].copy_from_slice(&0x1500u32.to_le_bytes());
        assert_eq!(get(&bytes, 0x1291), Err(INVALID));
        bytes[0x706] = 0; // padding instead of another epilogue
        assert_eq!(get(&bytes, 0x1291), Ok(bytes[0x700..0x70c].to_vec()));
        bytes[0x705] = 6;
        assert_eq!(get(&bytes, 0x1241), Err(INVALID));
        bytes[0x706] = 12; // explicit distance, no implicit tail
        assert_eq!(get(&bytes, 0x1241), Ok(bytes[0x700..0x70c].to_vec()));
        bytes[0x707] = 0x16; // distance 0x10c exceeds the function
        assert_eq!(get(&bytes, 0x1241), Err(INVALID));

        let mut bytes = fixture();
        bytes[0x620..0x624].copy_from_slice(&0x1401u32.to_le_bytes());
        assert_eq!(get(&bytes, 0x1291), Ok(INFO.to_vec()));
        for bad in [0x1419u32, 0x15fd, 0x01] {
            bytes[0x620..0x624].copy_from_slice(&bad.to_le_bytes());
            assert_eq!(get(&bytes, 0x1291), Err(INVALID));
        }
    }

    #[test]
    fn bad_pdata_and_unsupported_versions_do_not_escape_the_section() {
        let get = |bytes: &[u8], address| {
            Catalog::capture(&Pe::parse(bytes).unwrap(), 0x2000).get(address)
        };
        let mut bytes = fixture();
        bytes[0x700] = 3;
        assert_eq!(get(&bytes, 0x1241), Err(UNSUPPORTED));
        bytes[0x700] = 1;
        bytes[0x705] = 1; // ALLOC_LARGE requires an extra slot.
        assert_eq!(get(&bytes, 0x1241), Err(INVALID));
        bytes[0x608..0x60c].copy_from_slice(&0x15fcu32.to_le_bytes());
        bytes[0x7fc..].copy_from_slice(&[1, 4, 1, 0]);
        assert_eq!(get(&bytes, 0x1241), Err(INVALID));
        bytes[0x60c..0x610].copy_from_slice(&0x1250u32.to_le_bytes());
        assert_eq!(get(&bytes, 0x1270), Err(INVALID));
    }

    #[test]
    fn active_module_uses_registered_function_table_without_callbacks() {
        let mut image = [0u8; 256];
        image[0x80..0x88].copy_from_slice(&INFO);
        let base = image.as_ptr() as u64;
        let rf = RuntimeFunction {
            begin_rva: 0x10,
            end_rva: 0x28,
            unwind_rva: 0x80,
        };
        struct Registration<'a>(&'a RuntimeFunction);
        impl Drop for Registration<'_> {
            fn drop(&mut self) {
                unsafe {
                    RtlDeleteFunctionTable(self.0);
                }
            }
        }
        unsafe {
            let session = Session::new("");
            let h = session.handle();
            assert_eq!(
                SymLoadModule64(h, null_mut(), null(), null(), base, image.len() as u32),
                base
            );
            assert_ne!(RtlAddFunctionTable(&rf, 1, base), 0);
            let registration = Registration(&rf);
            let mut out = [0; 8];
            let mut size = out.len() as u32;
            assert_eq!(
                SymGetUnwindInfo(h, base + 0x16, out.as_mut_ptr(), &mut size),
                TRUE
            );
            assert_eq!(out, INFO);
            assert_eq!(
                SymGetUnwindInfo(h, base + 0x28, out.as_mut_ptr(), &mut size),
                FALSE
            );
            drop(registration);
            assert_eq!(
                SymGetUnwindInfo(h, base + 0x16, out.as_mut_ptr(), &mut size),
                FALSE
            );
            std::hint::black_box(&image);
        }
    }
}
