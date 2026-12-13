//! Read-only DbgHelp file identification. PE, DBG and PDB metadata adapted
//! from Wine 12.0-rc2 dlls/dbghelp/{path.c,pe_module.c,msc.c,tests/path.c}
//! and include/wine/mscvpdb.h. Copyright 1996 Eric Youngdale, 1999-2000
//! Ulrich Weigand, 2004-2009, 2023 Eric Pouech. LGPL-2.1-or-later.
//!
//! Wine leaves the index tuple and string unimplemented. The tuple follows
//! Microsoft's SymFindFileInPath contract, and the default SymSrv key uses
//! the timestamp/size or signature/age components of the symbol store layout.
//! No symbol store is contacted and no path embedded in a file is opened.

use super::paths_local::{local_file, local_metadata, write_path, Unit};
use super::{proc_key, read_le_u16, read_le_u32, sym_table, MSF7_MAGIC};
use crate::kernel32::memory::inaccessible;
use crate::types::*;
use std::fs::File;
use std::mem::{offset_of, size_of};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::ptr::addr_of_mut;

const ERROR_BAD_FORMAT: u32 = 11;
const ERROR_FILE_CORRUPT: u32 = 1392;
const MSF2_MAGIC: &[u8; 44] = b"Microsoft C/C++ program database 2.00\r\n\x1aJG\0\0";
const NAME_CAPACITY: usize = 261;
const DEBUG_ENTRY: u64 = 28;

type Result<T> = std::result::Result<T, u32>;

#[derive(Default, Debug)]
pub(super) struct FileIndex {
    pub(super) timestamp: u32,
    pub(super) size: u32,
    pub(super) guid: [u8; 16],
    pub(super) sig: u32,
    pub(super) age: u32,
    pub(super) is_pdb: bool,
    pub(super) is_dbg: bool,
    // Private symbol validation fields, outside the SYMSRV_INDEX_INFO ABI.
    pub(super) machine: u16,
    pub(super) omap: bool,
    pub(super) mixed_cv: bool,
    // IndexInfoW still reports the available PE/DBG fields in this case.
    pub(super) incomplete: bool,
    pub(super) legacy_pdb: bool,
    pub(super) stripped: bool,
    pub(super) dbgfile: String,
    pub(super) pdbfile: String,
}

// Indexing large images and symbol files needs only short, bounded reads.
// Offsets and lengths on disk are at most 32 bits. Widen before arithmetic
// and check against the open descriptor, including for truncated records.
struct Source {
    file: File,
    len: u64,
}

impl Source {
    fn contains(&self, at: u64, len: u64) -> bool {
        at.checked_add(len).is_some_and(|end| end <= self.len)
    }

    fn bytes<const N: usize>(&self, at: u64) -> Result<[u8; N]> {
        if !self.contains(at, N as u64) {
            return Err(ERROR_BAD_FORMAT);
        }
        let mut result = [0; N];
        self.file
            .read_exact_at(&mut result, at)
            .map_err(|_| ERROR_BAD_FORMAT)?;
        Ok(result)
    }

    fn dword(&self, at: u64) -> Result<u32> {
        self.bytes(at).map(u32::from_le_bytes)
    }

    fn name(&self, at: u64, len: u64, wide: bool) -> Result<String> {
        // Bound even a malicious SizeOfData. UTF-8 needs at most four bytes
        // for one code point. Never scan into a following debug record.
        let mut data = [0; NAME_CAPACITY * 4];
        let n = len.min(data.len() as u64) as usize;
        self.file
            .read_exact_at(&mut data[..n], at)
            .map_err(|_| ERROR_BAD_FORMAT)?;
        let data = &data[..n];
        if wide {
            let units = data
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]));
            let end = units.clone().position(|u| u == 0).ok_or(ERROR_BAD_FORMAT)?;
            String::from_utf16(&units.take(end).collect::<Vec<_>>())
                .map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)
        } else {
            let end = data.iter().position(|&b| b == 0).ok_or(ERROR_BAD_FORMAT)?;
            crate::strings::decode_cp(0, &data[..end])
                .or_else(|_| crate::strings::decode_cp(1252, &data[..end]))
                .map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)
        }
    }

    fn debug_entries(&self, mut index: FileIndex, at: u64, size: u64) -> Result<FileIndex> {
        // Limit work on malformed or sparse files. A real directory usually
        // has just a handful of entries. Its data blobs live outside it.
        if !self.contains(at, size) || size % DEBUG_ENTRY != 0 || size / DEBUG_ENTRY > 65536 {
            return Err(ERROR_BAD_FORMAT);
        }
        let mut have_misc = false;
        let mut have_cv = false;
        for i in 0..size / DEBUG_ENTRY {
            let dir = self.bytes::<28>(at + i * DEBUG_ENTRY)?;
            let kind = read_le_u32(&dir, 12).unwrap();
            let len = u64::from(read_le_u32(&dir, 16).unwrap());
            // An OMAP requires address translation for symbol lookup. File
            // indexing only records its presence, never follows its offsets.
            if matches!(kind, 7 | 8) && len != 0 {
                index.omap = true;
            }
            if kind != 2 && !(kind == 4 && index.stripped) {
                continue;
            }
            let raw = u64::from(read_le_u32(&dir, 24).unwrap());
            if raw == 0 || len < 4 || !self.contains(raw, len) {
                return Err(ERROR_BAD_FORMAT);
            }
            if kind == 2 {
                // RSDS and NB10 may coexist. Keep both identities, taking
                // the age and filename from the last recognised entry.
                match &self.bytes::<4>(raw)? {
                    b"RSDS" if len > 24 => {
                        index.guid = self.bytes(raw + 4)?;
                        index.age = self.dword(raw + 20)?;
                        index.pdbfile = self.name(raw + 24, len - 24, false)?;
                    }
                    b"NB10" if len > 16 => {
                        index.sig = self.dword(raw + 8)?;
                        index.age = self.dword(raw + 12)?;
                        index.pdbfile = self.name(raw + 16, len - 16, false)?;
                    }
                    b"RSDS" | b"NB10" => return Err(ERROR_BAD_FORMAT),
                    _ => continue,
                }
                index.mixed_cv = have_cv;
                have_cv = true;
            } else {
                if len < 12 {
                    return Err(ERROR_BAD_FORMAT);
                }
                let misc_len = u64::from(self.dword(raw + 4)?);
                if misc_len <= 12 || misc_len > len {
                    return Err(ERROR_BAD_FORMAT);
                }
                let wide = self.bytes::<1>(raw + 8)?[0] != 0;
                index.dbgfile = self.name(raw + 12, misc_len - 12, wide)?;
                have_misc = true;
            }
        }
        index.incomplete = size == 0 || (index.stripped && !have_misc);
        Ok(index)
    }

    fn pe(&self) -> Result<FileIndex> {
        let nt = u64::from(self.dword(0x3c)?);
        let header = self.bytes::<24>(nt)?;
        if nt < 64 || &header[..4] != b"PE\0\0" {
            return Err(ERROR_BAD_FORMAT);
        }
        let count = u64::from(read_le_u16(&header, 6).unwrap());
        let optional_len = u64::from(read_le_u16(&header, 20).unwrap());
        let optional = nt + 24;
        let sections = optional + optional_len;
        if !self.contains(optional, optional_len + count * 40) {
            return Err(ERROR_BAD_FORMAT);
        }
        let directories = match u16::from_le_bytes(self.bytes(optional)?) {
            0x10b => 96,
            0x20b => 112,
            _ => return Err(ERROR_BAD_FORMAT),
        };
        if optional_len < directories {
            return Err(ERROR_BAD_FORMAT);
        }
        let index = FileIndex {
            machine: read_le_u16(&header, 4).unwrap(),
            timestamp: read_le_u32(&header, 8).unwrap(),
            stripped: read_le_u16(&header, 22).unwrap() & 0x0200 != 0,
            size: self.dword(optional + 56)?,
            ..FileIndex::default()
        };
        if self.dword(optional + directories - 4)? <= 6 {
            return self.debug_entries(index, 0, 0);
        }
        if optional_len < directories + 7 * 8 {
            return Err(ERROR_BAD_FORMAT);
        }
        let entry = optional + directories + 6 * 8;
        let rva = u64::from(self.dword(entry)?);
        let len = u64::from(self.dword(entry + 4)?);
        if rva == 0 || len == 0 {
            return self.debug_entries(index, 0, 0);
        }
        let header_len = u64::from(self.dword(optional + 60)?);
        if rva < header_len && rva + len <= header_len {
            return self.debug_entries(index, rva, len);
        }
        // This is a disk file, so map the debug directory RVA through the
        // section's raw bytes. CodeView PointerToRawData is already a file offset.
        for section in 0..count {
            let fields = self.bytes::<12>(sections + 40 * section + 12)?;
            let start = u64::from(read_le_u32(&fields, 0).unwrap());
            let raw_len = u64::from(read_le_u32(&fields, 4).unwrap());
            if rva >= start && rva - start + len <= raw_len {
                let raw = u64::from(read_le_u32(&fields, 8).unwrap());
                return self.debug_entries(index, raw + (rva - start), len);
            }
        }
        Err(ERROR_BAD_FORMAT)
    }

    fn dbg(&self) -> Result<FileIndex> {
        let header = self.bytes::<48>(0)?;
        let index = FileIndex {
            is_dbg: true,
            machine: read_le_u16(&header, 4).unwrap(),
            timestamp: read_le_u32(&header, 8).unwrap(),
            size: read_le_u32(&header, 20).unwrap(),
            ..FileIndex::default()
        };
        let sections = u64::from(read_le_u32(&header, 24).unwrap());
        let names = u64::from(read_le_u32(&header, 28).unwrap());
        let size = u64::from(read_le_u32(&header, 32).unwrap());
        self.debug_entries(index, 48 + sections * 40 + names, size)
    }
}

// The line-table reader in the parent module expands a complete MSF 7
// directory and whole streams. For index queries only the first block of
// streams 1 and 3 is needed. Read their directory words by logical offset,
// including when the directory spans discontiguous physical blocks.
struct Directory<'a> {
    file: &'a Source,
    block: u64,
    blocks: u64,
    map: u64,
    len: u64,
    legacy: bool,
}

impl<'a> Directory<'a> {
    fn open(file: &'a Source, legacy: bool) -> Option<Self> {
        let block = u64::from(file.dword(if legacy { 44 } else { 32 }).ok()?);
        if !(512..=65536).contains(&block) || !block.is_power_of_two() {
            return None;
        }
        let (blocks, map, len) = if legacy {
            // MSF 2 stores the 16-bit directory page numbers inline.
            let pages = u16::from_le_bytes(file.bytes(50).ok()?);
            (u64::from(pages), 60, u64::from(file.dword(52).ok()?))
        } else {
            let pages = file.dword(40).ok()?;
            let map = u64::from(file.dword(52).ok()?) * block;
            (u64::from(pages), map, u64::from(file.dword(44).ok()?))
        };
        let map_len = len.div_ceil(block) * if legacy { 2 } else { 4 };
        if map == 0
            || blocks * block > file.len
            || len < 4
            || map + map_len > blocks * block
            || map % block + map_len > block
        {
            return None;
        }
        Some(Self {
            file,
            block,
            blocks,
            map,
            len,
            legacy,
        })
    }

    fn page_width(&self) -> u64 {
        if self.legacy {
            2
        } else {
            4
        }
    }

    fn page_offset(&self, at: u64) -> Option<u64> {
        let page = if self.legacy {
            u64::from(u16::from_le_bytes(self.file.bytes(at).ok()?))
        } else {
            u64::from(self.file.dword(at).ok()?)
        };
        (page > 0 && page < self.blocks).then_some(page * self.block)
    }

    fn location(&self, offset: u64, width: u64) -> Option<u64> {
        let inside = offset % self.block;
        if offset + width > self.len || inside + width > self.block {
            return None;
        }
        let table = self.map + offset / self.block * self.page_width();
        Some(self.page_offset(table)? + inside)
    }

    fn stream(&self, wanted: u64, header_len: u32) -> Option<u64> {
        let count = u64::from(self.file.dword(self.location(0, 4)?).ok()?);
        let stride = if self.legacy { 8 } else { 4 };
        let mut pages = 4 + count * stride;
        if wanted >= count || pages > self.len {
            return None;
        }
        for i in 0..=wanted {
            let size = self.file.dword(self.location(4 + i * stride, 4)?).ok()?;
            // A deleted stream consumes no directory page numbers.
            let size = if size == u32::MAX { 0 } else { size };
            let span = u64::from(size).div_ceil(self.block) * self.page_width();
            if pages + span > self.len {
                return None;
            }
            if i == wanted {
                if size < header_len {
                    return None;
                }
                return self.page_offset(self.location(pages, self.page_width())?);
            }
            pages += span;
        }
        None
    }

    fn index(&self) -> Option<FileIndex> {
        let mut index = FileIndex {
            is_pdb: true,
            legacy_pdb: self.legacy,
            ..FileIndex::default()
        };
        let root = self.stream(1, if self.legacy { 12 } else { 28 })?;
        let version = self.file.dword(root).ok()?;
        if self.legacy {
            if !matches!(version, 19950623 | 19950814 | 19960307 | 19970604) {
                return None;
            }
            index.sig = self.file.dword(root + 4).ok()?;
            index.guid[..4].copy_from_slice(&index.sig.to_le_bytes());
            index.age = self.file.dword(root + 8).ok()?;
        } else {
            // The identity includes the DBI age, which may differ from the
            // age in the PDB info stream (Wine tests/path.c).
            let dbi = self.stream(3, 12)?;
            if version != 20000404 || self.file.dword(dbi + 4).ok()? != 19990903 {
                return None;
            }
            index.guid = self.file.bytes(root + 12).ok()?;
            index.age = self.file.dword(dbi + 8).ok()?;
        }
        Some(index)
    }
}

pub(super) fn read_index(name: &str) -> Result<FileIndex> {
    let host = local_file(name).map_err(|error| match error {
        err::ERROR_PATH_NOT_FOUND => err::ERROR_FILE_NOT_FOUND,
        other => other,
    })?;
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(host)
        .map_err(|_| err::ERROR_FILE_NOT_FOUND)?;
    // O_NOFOLLOW checks only the last component. Check the whole guest
    // path and its identity again before reading the descriptor.
    let metadata = local_metadata(&file, name)?;
    if metadata.len() == 0 {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    let source = Source {
        file,
        len: metadata.len(),
    };
    let magic = source.bytes::<32>(0)?;
    match &magic[..2] {
        b"MZ" => return source.pe(),
        b"DI" => return source.dbg(),
        _ => {}
    }
    let legacy = &magic != MSF7_MAGIC;
    if legacy && &source.bytes::<44>(0)? != MSF2_MAGIC {
        return Err(ERROR_BAD_FORMAT);
    }
    Directory::open(&source, legacy)
        .and_then(|dir| dir.index())
        .ok_or(ERROR_FILE_CORRUPT)
}

// SYMSRV_INDEX_INFO[A/W]. Keep the platform C layout but write the fields
// separately: the guest can supply an unaligned buffer, and the size field,
// padding, and tails of the filename arrays belong to the caller.
#[repr(C)]
struct Info<C> {
    size_of_struct: u32,
    file: [C; NAME_CAPACITY],
    stripped: BOOL,
    timestamp: u32,
    size: u32,
    dbgfile: [C; NAME_CAPACITY],
    pdbfile: [C; NAME_CAPACITY],
    guid: GUID,
    sig: u32,
    age: u32,
}

const _: () = {
    assert!(size_of::<GUID>() == 16);
    assert!(size_of::<Info<u8>>() == 828);
    assert!(size_of::<Info<u16>>() == 1608);
    assert!(offset_of!(Info<u8>, guid) == 804);
    assert!(offset_of!(Info<u16>, guid) == 1584);
};

fn finish(result: Result<()>) -> BOOL {
    let error = result.err().unwrap_or(err::ERROR_SUCCESS);
    crate::teb::set_last_error(error);
    BOOL::from(error == err::ERROR_SUCCESS)
}

unsafe fn index_info<C: Unit>(file: *const C, output: LPVOID) -> Result<()> {
    if output.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if inaccessible(output as usize, size_of::<u32>(), false).is_some() {
        return Err(err::ERROR_NOACCESS);
    }
    if output.cast::<u32>().read_unaligned() < size_of::<Info<C>>() as u32 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if inaccessible(output as usize, size_of::<Info<C>>(), true).is_some() {
        return Err(err::ERROR_NOACCESS);
    }
    let path = C::input(file)?;
    let index = read_index(&path)?;
    // Wine's ANSI thunk converts only a successful wide result.
    if index.incomplete && size_of::<C>() == 1 {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let file = C::encode(path.rsplit(['\\', '/', ':']).next().unwrap_or_default());
    let dbg = C::encode(&index.dbgfile);
    let pdb = C::encode(&index.pdbfile);
    if [file.len(), dbg.len(), pdb.len()]
        .into_iter()
        .any(|n| n > NAME_CAPACITY)
    {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let info = output.cast::<Info<C>>();
    write_path(addr_of_mut!((*info).file).cast(), &file);
    write_path(addr_of_mut!((*info).dbgfile).cast(), &dbg);
    write_path(addr_of_mut!((*info).pdbfile).cast(), &pdb);
    addr_of_mut!((*info).stripped).write_unaligned(BOOL::from(index.stripped));
    addr_of_mut!((*info).timestamp).write_unaligned(index.timestamp);
    addr_of_mut!((*info).size).write_unaligned(index.size);
    addr_of_mut!((*info).guid)
        .cast::<[u8; 16]>()
        .write_unaligned(index.guid);
    addr_of_mut!((*info).sig).write_unaligned(index.sig);
    addr_of_mut!((*info).age).write_unaligned(index.age);
    if index.incomplete {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    Ok(())
}

pub unsafe extern "win64" fn SymSrvGetFileIndexInfo(
    file: LPCSTR,
    info: LPVOID,
    _flags: u32,
) -> BOOL {
    finish(index_info(file, info))
}

pub unsafe extern "win64" fn SymSrvGetFileIndexInfoW(
    file: LPCWSTR,
    info: LPVOID,
    _flags: u32,
) -> BOOL {
    finish(index_info(file, info))
}

unsafe fn indexes<C: Unit>(
    file: *const C,
    id: *mut GUID,
    val1: *mut u32,
    val2: *mut u32,
) -> Result<()> {
    if id.is_null() || val1.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if inaccessible(id as usize, size_of::<GUID>(), true).is_some()
        || inaccessible(val1 as usize, size_of::<u32>(), true).is_some()
        || (!val2.is_null() && inaccessible(val2 as usize, size_of::<u32>(), true).is_some())
    {
        return Err(err::ERROR_NOACCESS);
    }
    let index = read_index(&C::input(file)?)?;
    // An image identifies itself by timestamp/size even if it contains a
    // reference to a PDB with its own (different) GUID/age.
    let (key, value) = if index.is_pdb {
        (index.guid, index.age)
    } else {
        let mut key = [0; 16];
        key[..4].copy_from_slice(&index.timestamp.to_le_bytes());
        (key, index.size)
    };
    id.cast::<[u8; 16]>().write_unaligned(key);
    val1.write_unaligned(value);
    if !val2.is_null() {
        val2.write_unaligned(0);
    }
    Ok(())
}

pub unsafe extern "win64" fn SymSrvGetFileIndexes(
    file: LPCSTR,
    id: *mut GUID,
    val1: *mut u32,
    val2: *mut u32,
    _flags: u32,
) -> BOOL {
    finish(indexes(file, id, val1, val2))
}

pub unsafe extern "win64" fn SymSrvGetFileIndexesW(
    file: LPCWSTR,
    id: *mut GUID,
    val1: *mut u32,
    val2: *mut u32,
    _flags: u32,
) -> BOOL {
    finish(indexes(file, id, val1, val2))
}

pub(super) fn index_key(index: &FileIndex) -> String {
    if !index.is_pdb {
        return format!("{:08X}{:x}", index.timestamp, index.size);
    }
    if index.legacy_pdb {
        return format!("{:08X}{:x}", index.sig, index.age);
    }
    // The first three GUID fields are little-endian, the last eight bytes
    // appear in memory order. SymSrv keys omit punctuation.
    let mut bytes = index.guid;
    bytes[..4].reverse();
    bytes[4..6].reverse();
    bytes[6..8].reverse();
    format!("{:032X}{:x}", u128::from_be_bytes(bytes), index.age)
}

unsafe fn index_string<C: Unit + Default + PartialEq>(
    process: HANDLE,
    srv_path: *const C,
    file: *const C,
    output: *mut C,
    size: usize,
) -> Result<()> {
    if output.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !sym_table().lock().unwrap().contains_key(&proc_key(process)) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    // Only the default offline key is supported. An explicit provider could
    // select a different layout. Never dereference its path beyond the NUL check.
    if !srv_path.is_null() {
        if inaccessible(srv_path as usize, size_of::<C>(), false).is_some() {
            return Err(err::ERROR_NOACCESS);
        }
        if srv_path.read_unaligned() != C::default() {
            log::warn!("SymSrvGetFileIndexString supports only the default offline provider");
            return Err(err::ERROR_NOT_SUPPORTED);
        }
    }
    let index = read_index(&C::input(file)?)?;
    let key = C::encode(&index_key(&index));
    if key.len() > size {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if inaccessible(output as usize, key.len() * size_of::<C>(), true).is_some() {
        return Err(err::ERROR_NOACCESS);
    }
    write_path(output, &key);
    Ok(())
}

pub unsafe extern "win64" fn SymSrvGetFileIndexString(
    process: HANDLE,
    srv_path: LPCSTR,
    file: LPCSTR,
    index: LPSTR,
    size: usize,
    _flags: u32,
) -> BOOL {
    finish(index_string(process, srv_path, file, index, size))
}

pub unsafe extern "win64" fn SymSrvGetFileIndexStringW(
    process: HANDLE,
    srv_path: LPCWSTR,
    file: LPCWSTR,
    index: LPWSTR,
    size: usize,
    _flags: u32,
) -> BOOL {
    finish(index_string(process, srv_path, file, index, size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{strings, teb};
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};

    const GUID_BYTES: [u8; 16] = [
        0xcd, 0xab, 0x34, 0x12, 0x56, 0x34, 0x78, 0x56, 0xa0, 0xb0, 0xc0, 0xd0, 0xe0, 0xf0, 0x0a,
        0x0b,
    ];
    const IMAGE: &str = r"Q:\IndexFixture\module.dll";
    const SYMBOLS: &str = r"Q:\IndexFixture\debug.pdb";

    struct Fixture {
        dir: PathBuf,
        _mount: crate::path::tests::ScopedMountGuard,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "dbghelp_index_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&dir).unwrap();
            let mount = crate::path::tests::scoped_mount_for_test(r"Q:\IndexFixture", &dir);
            Self { dir, _mount: mount }
        }

        fn write(&self, path: &str, bytes: &[u8]) {
            std::fs::write(self.dir.join(path.rsplit('\\').next().unwrap()), bytes).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn put(data: &mut [u8], off: usize, val: u32) {
        data[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn pe(pe64: bool, stripped: bool, entries: &[(u32, &[u8])]) -> Vec<u8> {
        let mut data = vec![0; 0x200 + entries.len() * 28];
        data[..2].copy_from_slice(b"MZ");
        put(&mut data, 0x3c, 64);
        data[64..68].copy_from_slice(b"PE\0\0");
        put(&mut data, 68, if pe64 { 0x18664 } else { 0x1014c });
        put(&mut data, 72, 0x0123abcd);
        let optional = if pe64 { 240 } else { 224 };
        put(
            &mut data,
            84,
            optional | if stripped { 0x02000000 } else { 0 },
        );
        put(&mut data, 88, if pe64 { 0x20b } else { 0x10b });
        put(&mut data, 88 + 56, 0x30cafe);
        put(&mut data, 88 + 60, 0x200);
        let dirs = 88 + if pe64 { 112 } else { 96 };
        put(&mut data, dirs - 4, 16);
        put(&mut data, dirs + 48, 0x2000);
        put(&mut data, dirs + 52, (28 * entries.len()) as u32);
        let section = 88 + optional as usize;
        put(&mut data, section + 12, 0x2000);
        put(&mut data, section + 16, 0x200);
        put(&mut data, section + 20, 0x200);
        for (i, &(kind, payload)) in entries.iter().enumerate() {
            let at = 0x200 + i * 28;
            let raw = data.len() as u32;
            put(&mut data, at + 12, kind);
            put(&mut data, at + 16, payload.len() as u32);
            put(&mut data, at + 24, raw);
            data.extend_from_slice(payload);
        }
        data
    }

    fn rsds() -> Vec<u8> {
        [
            b"RSDS".as_slice(),
            &GUID_BYTES,
            &124u32.to_le_bytes(),
            b"pdbds.pdb\0",
        ]
        .concat()
    }

    fn odd_wide(s: &str) -> Vec<u8> {
        let mut bytes = vec![0xa5];
        bytes.extend(strings::to_wide_z(s).into_iter().flat_map(u16::to_le_bytes));
        bytes
    }

    #[test]
    fn pe_mixed_codeview_records_and_unaligned_info() {
        let temp = Fixture::new();
        let old = [
            b"NB10\0\0\0\0".as_slice(),
            &0xaaaabbbbu32.to_le_bytes(),
            &123u32.to_le_bytes(),
            b"pdbjg.pdb\0",
        ]
        .concat();
        let mut misc = vec![0; 12];
        put(&mut misc, 0, 1);
        misc[8] = 1;
        misc.extend_from_slice(&odd_wide(".\\é.dbg")[1..]);
        let length = misc.len() as u32;
        put(&mut misc, 4, length);
        let name = odd_wide(IMAGE);
        let path = name.as_ptr().wrapping_add(1).cast();
        for pe64 in [false, true] {
            temp.write(
                IMAGE,
                &pe(pe64, true, &[(2, &old), (4, &misc), (2, &rsds())]),
            );
            let index = read_index(IMAGE).unwrap();
            assert_eq!(index.machine, if pe64 { 0x8664 } else { 0x014c });
            assert!(index.mixed_cv && !index.omap);
            let mut out = [0xa5u8; 1610];
            unsafe {
                let p = out.as_mut_ptr().add(1);
                p.cast::<u32>().write_unaligned(1608);
                assert_eq!(SymSrvGetFileIndexInfoW(path, p.cast(), 0), TRUE);
                assert_eq!(teb::last_error(), 0);
                assert_eq!(strings::from_wide(p.add(4).cast()), "module.dll");
                assert_eq!(p.add(528).cast::<u32>().read_unaligned(), 1);
                assert_eq!(p.add(532).cast::<u32>().read_unaligned(), 0x0123abcd);
                assert_eq!(p.add(536).cast::<u32>().read_unaligned(), 0x30cafe);
                assert_eq!(strings::from_wide(p.add(540).cast()), ".\\é.dbg");
                assert_eq!(strings::from_wide(p.add(1062).cast()), "pdbds.pdb");
                assert_eq!(p.add(1584).cast::<[u8; 16]>().read_unaligned(), GUID_BYTES);
                assert_eq!(p.add(1600).cast::<u32>().read_unaligned(), 0xaaaabbbb);
                assert_eq!(p.add(1604).cast::<u32>().read_unaligned(), 124);
                assert_eq!((out[0], out[1609]), (0xa5, 0xa5));
            }
        }
    }

    #[test]
    fn incomplete_images_keep_wide_fields_and_image_index() {
        let temp = Fixture::new();
        let name = strings::to_wide_z(IMAGE);
        let ansi = u8::encode(IMAGE);
        for image in [pe(true, true, &[(2, &rsds())]), pe(false, false, &[])] {
            temp.write(IMAGE, &image);
            let mut out = [0xa5; 1608];
            put(&mut out, 0, 1608);
            unsafe {
                assert_eq!(
                    SymSrvGetFileIndexInfoW(name.as_ptr(), out.as_mut_ptr().cast(), 0),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_BAD_EXE_FORMAT);
                assert_eq!(read_le_u32(&out, 532), Some(0x0123abcd));
                assert_eq!(read_le_u32(&out, 536), Some(0x30cafe));
                let before = out;
                assert_eq!(
                    SymSrvGetFileIndexInfo(ansi.as_ptr(), out.as_mut_ptr().cast(), 0),
                    FALSE
                );
                assert_eq!(out, before);
                let mut tuple = [0xffu8; 26];
                let p = tuple.as_mut_ptr().add(1);
                assert_eq!(
                    SymSrvGetFileIndexes(
                        ansi.as_ptr(),
                        p.cast(),
                        p.add(16).cast(),
                        p.add(20).cast(),
                        0
                    ),
                    TRUE
                );
                assert_eq!(read_le_u32(&tuple, 1), Some(0x0123abcd));
                assert_eq!(&tuple[5..17], &[0; 12]);
                assert_eq!(read_le_u32(&tuple, 17), Some(0x30cafe));
                assert_eq!(read_le_u32(&tuple, 21), Some(0));
                assert_eq!((tuple[0], tuple[25]), (0xff, 0xff));
            }
        }
    }

    #[test]
    fn omap_and_multiple_recognized_records_flag_ambiguous_symbols() {
        let temp = Fixture::new();
        let cv = rsds();
        for kind in [7, 8] {
            temp.write(
                IMAGE,
                &pe(true, false, &[(kind, &[]), (2, b"NB09"), (2, &cv)]),
            );
            let index = read_index(IMAGE).unwrap();
            assert!(!index.omap && !index.mixed_cv);
            temp.write(
                IMAGE,
                &pe(true, false, &[(2, &cv), (kind, &[0; 8]), (2, &cv)]),
            );
            let index = read_index(IMAGE).unwrap();
            assert!(index.omap && index.mixed_cv);
            assert_eq!(index.guid, GUID_BYTES);
        }
    }

    #[test]
    fn dbg_skips_sections_and_exported_names_and_uses_header_timestamp() {
        let temp = Fixture::new();
        let sym = r"Q:\IndexFixture\foo.dbg";
        let entry = 48 + 40 + 7;
        let mut data = vec![0; entry + 28];
        data[..2].copy_from_slice(b"DI");
        put(&mut data, 4, 0x8664);
        put(&mut data, 8, 0x1234);
        put(&mut data, 20, 0x560000);
        put(&mut data, 24, 1);
        put(&mut data, 28, 7);
        put(&mut data, 32, 28);
        let cv = rsds();
        put(&mut data, entry + 4, 0x1226);
        put(&mut data, entry + 12, 2);
        put(&mut data, entry + 16, cv.len() as u32);
        put(&mut data, entry + 24, (entry + 28) as u32);
        data.extend_from_slice(&cv);
        temp.write(sym, &data);
        let index = read_index(sym).unwrap();
        assert!(index.is_dbg && !index.omap && !index.mixed_cv);
        assert_eq!(index.machine, 0x8664);
        let mut buf = [0xa5; 830];
        put(&mut buf, 1, 828);
        unsafe {
            let out = buf.as_mut_ptr().add(1);
            assert_eq!(
                SymSrvGetFileIndexInfo(u8::encode(sym).as_ptr(), out.cast(), 0),
                TRUE
            );
            assert_eq!(strings::from_ansi(out.add(4)), "foo.dbg");
            assert_eq!(strings::from_ansi(out.add(541)), "pdbds.pdb");
        }
        assert_eq!(read_le_u32(&buf, 1 + 272), Some(0x1234));
        assert_eq!(read_le_u32(&buf, 1 + 276), Some(0x560000));
        assert_eq!(&buf[805..821], &GUID_BYTES);
        assert_eq!(read_le_u32(&buf, 1 + 824), Some(124));
        assert_eq!((buf[0], buf[829]), (0xa5, 0xa5));
        data.pop();
        temp.write(sym, &data);
        assert_eq!(read_index(sym).unwrap_err(), ERROR_BAD_FORMAT);
    }

    #[test]
    fn modern_pdb_dbi_age_and_bounded_offline_key() {
        let temp = Fixture::new();
        let mut pdb = super::super::tests::build_minimal_pdb_with_id("f.c", 0, 1, GUID_BYTES, 0xf1);
        // In the shared fixture block 3 is stream 1. This age must lose
        // to stream 3's DBI age, even if the two disagree.
        put(&mut pdb, 3 * 4096 + 8, 0xffff_ff0e);
        temp.write(SYMBOLS, &pdb);
        let name = strings::to_wide_z(SYMBOLS);
        let ansi = u8::encode(SYMBOLS);
        let mut guid = [0; 16];
        let mut age = 0;
        let key = "1234ABCD34565678A0B0C0D0E0F00A0Bf1";
        let process = &mut age as *mut u32 as HANDLE;
        let mut buf = [0xa5u8; 72];
        unsafe {
            assert_eq!(
                SymSrvGetFileIndexesW(
                    name.as_ptr(),
                    guid.as_mut_ptr().cast(),
                    &mut age,
                    null_mut(),
                    0
                ),
                TRUE
            );
            assert_eq!(guid, GUID_BYTES);
            assert_eq!(age, 0xf1);
            let out = buf.as_mut_ptr().add(1);
            assert_eq!(
                SymSrvGetFileIndexString(process, null(), ansi.as_ptr(), out, 35, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(super::super::SymInitialize(process, null(), FALSE), TRUE);
            assert_eq!(
                SymSrvGetFileIndexStringW(process, null(), name.as_ptr(), out.cast(), key.len(), 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(buf, [0xa5; 72]);
            assert_eq!(
                SymSrvGetFileIndexStringW(
                    process,
                    null(),
                    name.as_ptr(),
                    out.cast(),
                    key.len() + 1,
                    0
                ),
                TRUE
            );
            assert_eq!(strings::from_wide(out.cast()), key);
            assert_eq!((buf[0], buf[71]), (0xa5, 0xa5));
            assert_eq!(
                SymSrvGetFileIndexString(
                    process,
                    c"srv*".as_ptr().cast(),
                    ansi.as_ptr(),
                    out,
                    35,
                    0
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(
                SymSrvGetFileIndexString(process, null(), ansi.as_ptr(), out, 35, 0),
                TRUE
            );
            assert_eq!(strings::from_ansi(out), key);
            assert_eq!(super::super::SymCleanup(process), TRUE);
        }
        put(&mut pdb, 40, u32::MAX);
        temp.write(SYMBOLS, &pdb);
        assert_eq!(read_index(SYMBOLS).unwrap_err(), ERROR_FILE_CORRUPT);
    }

    #[test]
    fn pdb_directory_pages_are_logical_and_checked_individually() {
        // 127 sizes fill the first directory page exactly. The list of
        // stream blocks starts on a noncontiguous second page.
        let temp = Fixture::new();
        let mut pdb = vec![0; 6 * 512];
        pdb[..32].copy_from_slice(MSF7_MAGIC);
        put(&mut pdb, 32, 512);
        put(&mut pdb, 40, 6);
        put(&mut pdb, 44, 520);
        put(&mut pdb, 52, 1);
        put(&mut pdb, 512, 2);
        put(&mut pdb, 516, 5);
        put(&mut pdb, 1024, 127);
        put(&mut pdb, 1028, u32::MAX); // absent stream
        put(&mut pdb, 1032, 28);
        put(&mut pdb, 1040, 64);
        put(&mut pdb, 5 * 512, 3);
        put(&mut pdb, 5 * 512 + 4, 4);
        put(&mut pdb, 3 * 512, 20000404);
        put(&mut pdb, 3 * 512 + 8, 1);
        pdb[3 * 512 + 12..3 * 512 + 28].copy_from_slice(&GUID_BYTES);
        put(&mut pdb, 4 * 512, u32::MAX);
        put(&mut pdb, 4 * 512 + 4, 19990903);
        put(&mut pdb, 4 * 512 + 8, 2);
        temp.write(SYMBOLS, &pdb);
        let index = read_index(SYMBOLS).unwrap();
        assert_eq!((index.guid, index.age), (GUID_BYTES, 2));

        for (at, value) in [(52, 0), (516, 6), (44, 519), (5 * 512 + 4, 0), (1040, 11)] {
            let mut corrupt = pdb.clone();
            put(&mut corrupt, at, value);
            temp.write(SYMBOLS, &corrupt);
            assert_eq!(read_index(SYMBOLS).unwrap_err(), ERROR_FILE_CORRUPT);
        }
    }

    #[test]
    fn legacy_pdb_uses_signature_in_first_guid_word() {
        let temp = Fixture::new();
        let mut pdb = vec![0; 3 * 512];
        pdb[..44].copy_from_slice(MSF2_MAGIC);
        put(&mut pdb, 44, 512);
        put(&mut pdb, 48, 3 << 16);
        put(&mut pdb, 52, 22);
        put(&mut pdb, 60, 1);
        put(&mut pdb, 512, 2);
        put(&mut pdb, 512 + 4, u32::MAX);
        put(&mut pdb, 512 + 12, 16);
        put(&mut pdb, 512 + 20, 2);
        put(&mut pdb, 1024, 19970604);
        put(&mut pdb, 1028, 0x37a8f40e);
        put(&mut pdb, 1032, 2);
        temp.write(SYMBOLS, &pdb);
        let index = read_index(SYMBOLS).unwrap();
        assert!(index.legacy_pdb);
        assert_eq!((index.sig, index.age), (0x37a8f40e, 2));
        assert_eq!(index.guid[..4], index.sig.to_le_bytes());
        assert_eq!(index.guid[4..], [0; 12]);
        assert_eq!(index_key(&index), "37A8F40E2");
        put(&mut pdb, 512 + 20, 3);
        temp.write(SYMBOLS, &pdb);
        assert_eq!(read_index(SYMBOLS).unwrap_err(), ERROR_FILE_CORRUPT);
    }

    #[test]
    fn invalid_buffers_missing_files_and_corrupt_records_fail_without_writes() {
        let temp = Fixture::new();
        let mut out = [0xa5u8; 828];
        put(&mut out, 0, 827);
        let name = u8::encode(IMAGE);
        unsafe {
            assert_eq!(
                SymSrvGetFileIndexInfo(name.as_ptr(), out.as_mut_ptr().cast(), 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SymSrvGetFileIndexInfoW(null(), null_mut(), 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                SymSrvGetFileIndexInfo(name.as_ptr(), usize::MAX as LPVOID, 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            put(&mut out, 0, 828);
            let before = out;
            assert_eq!(
                SymSrvGetFileIndexInfo(name.as_ptr(), out.as_mut_ptr().cast(), 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(
                SymSrvGetFileIndexes(name.as_ptr(), null_mut(), null_mut(), null_mut(), 0),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            temp.write(IMAGE, &pe(true, false, &[(2, &rsds())]));
            let mut age = 0xdead_beef;
            assert_eq!(
                SymSrvGetFileIndexes(
                    name.as_ptr(),
                    out.as_mut_ptr().cast(),
                    &mut age,
                    usize::MAX as *mut u32,
                    0,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(age, 0xdead_beef);
            assert_eq!(out, before);
            let mut cv = rsds();
            cv.pop(); // Unterminated name must not read the next record.
            temp.write(IMAGE, &pe(true, false, &[(2, &cv), (2, &rsds())]));
            assert_eq!(
                SymSrvGetFileIndexInfo(name.as_ptr(), out.as_mut_ptr().cast(), 0),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_BAD_FORMAT);
            assert_eq!(out, before);
        }
        let mut image = pe(true, false, &[(2, &rsds())]);
        put(&mut image, 0x200 + 24, u32::MAX);
        temp.write(IMAGE, &image);
        assert_eq!(read_index(IMAGE).unwrap_err(), ERROR_BAD_FORMAT);
        let alias = temp.dir.join("alias.dll");
        std::os::unix::fs::symlink(temp.dir.join("module.dll"), &alias).unwrap();
        assert_eq!(
            read_index(r"Q:\IndexFixture\alias.dll").unwrap_err(),
            err::ERROR_ACCESS_DENIED
        );
    }

    #[test]
    fn file_index_exports_have_the_expected_win64_signatures() {
        macro_rules! check {
            ($name:ident, $($ty:ty),*) => {{
                let typed: unsafe extern "win64" fn($($ty),*) -> BOOL = $name;
                assert_eq!(crate::lookup("dbghelp.dll", stringify!($name)), Some(typed as *const ()));
            }};
        }
        check!(SymSrvGetFileIndexInfo, LPCSTR, LPVOID, u32);
        check!(SymSrvGetFileIndexInfoW, LPCWSTR, LPVOID, u32);
        check!(
            SymSrvGetFileIndexes,
            LPCSTR,
            *mut GUID,
            *mut u32,
            *mut u32,
            u32
        );
        check!(
            SymSrvGetFileIndexesW,
            LPCWSTR,
            *mut GUID,
            *mut u32,
            *mut u32,
            u32
        );
        check!(
            SymSrvGetFileIndexString,
            HANDLE,
            LPCSTR,
            LPCSTR,
            LPSTR,
            usize,
            u32
        );
        check!(
            SymSrvGetFileIndexStringW,
            HANDLE,
            LPCWSTR,
            LPCWSTR,
            LPWSTR,
            usize,
            u32
        );
    }
}
