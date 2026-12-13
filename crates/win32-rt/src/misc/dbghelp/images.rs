//! Read-only PE and minidump helpers for guest-owned mappings.
//!
//! Adapted from Wine 12.0-rc2 dlls/dbghelp/{dbghelp.c,image.c,pe_module.c,
//! minidump.c} and dlls/ntdll/loader.c. Copyright 1996 Eric Youngdale,
//! 1999-2000 Ulrich Weigand, 2004-2007 Eric Pouech, 1995, 2003 Alexandre
//! Julliard and 2002 Dmitry Timoshkov for CodeWeavers. LGPL-2.1-or-later.

use super::ImageNtHeader;
use crate::types::*;
use std::ptr::null_mut;

// Imagehlp's API version is independent of the Windows release.
static API_VERSION: [u16; 4] = [4, 0, 2, 0];
static EXT_API_VERSION: [u16; 4] = [5, 5, 5, 0];

pub unsafe extern "win64" fn ImagehlpApiVersion() -> *const u16 {
    API_VERSION.as_ptr()
}

pub unsafe extern "win64" fn ImagehlpApiVersionEx(version: *mut u16) -> *mut u16 {
    if !version.is_null() {
        version.cast::<[u16; 4]>().write_unaligned(API_VERSION);
    }
    version
}

pub unsafe extern "win64" fn ExtensionApiVersion() -> *const u16 {
    EXT_API_VERSION.as_ptr()
}

// None of the mapping APIs supplies its buffer's length. Read only the fixed
// fields needed for each step via the same fault-safe reader as ImageNtHeader.
fn fetch<const N: usize>(base: usize, offset: usize) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    let start = base.checked_add(offset)?;
    start.checked_add(N)?;
    crate::crash::safe_read(start as u64, &mut bytes).then_some(bytes)
}

fn word(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn dword(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

pub unsafe extern "win64" fn GetTimestampForLoadedLibrary(module: HMODULE) -> u32 {
    let nt = ImageNtHeader(module);
    if nt.is_null() {
        return 0;
    }
    fetch(nt as usize, 8).map(u32::from_le_bytes).unwrap_or(0)
}

struct Section {
    address: usize,
    virtual_start: u32,
    size: u32,
    raw_offset: u32,
}

impl Section {
    fn read(address: usize) -> Option<Self> {
        let data = fetch::<12>(address, 12)?;
        Some(Self {
            address,
            virtual_start: dword(&data, 0),
            size: dword(&data, 4),
            raw_offset: dword(&data, 8),
        })
    }

    fn contains(&self, rva: u32) -> bool {
        rva.checked_sub(self.virtual_start)
            .is_some_and(|d| d < self.size)
    }

    fn find(nt: usize, rva: u32) -> Option<Self> {
        let header = fetch::<24>(nt, 0)?;
        if &header[..4] != b"PE\0\0" {
            return None;
        }
        let count = word(&header, 6) as usize;
        let first = nt.checked_add(24 + word(&header, 20) as usize)?;
        for i in 0..count {
            let section = Self::read(first.checked_add(40 * i)?)?;
            if section.contains(rva) {
                return Some(section);
            }
        }
        None
    }
}

pub unsafe extern "win64" fn ImageRvaToSection(nt: LPCVOID, _base: LPVOID, rva: u32) -> LPVOID {
    Section::find(nt as usize, rva).map_or(null_mut(), |s| s.address as LPVOID)
}

pub unsafe extern "win64" fn ImageRvaToVa(
    nt: LPCVOID,
    base: LPVOID,
    rva: u32,
    cache: *mut LPVOID,
) -> LPVOID {
    let cached = if cache.is_null() {
        null_mut()
    } else {
        cache.read_unaligned()
    };
    let section = (!cached.is_null())
        .then(|| Section::read(cached as usize))
        .flatten()
        .filter(|s| s.contains(rva))
        .or_else(|| Section::find(nt as usize, rva));
    let Some(section) = section else {
        return null_mut();
    };
    let Some(offset) = section.raw_offset.checked_add(rva - section.virtual_start) else {
        return null_mut();
    };
    let Some(address) = (base as usize).checked_add(offset as usize) else {
        return null_mut();
    };
    if !cache.is_null() {
        cache.write_unaligned(section.address as LPVOID);
    }
    address as LPVOID
}

pub unsafe extern "win64" fn ImageDirectoryEntryToDataEx(
    base: LPVOID,
    image: BOOLEAN,
    directory: u16,
    size: *mut u32,
    section: *mut LPVOID,
) -> LPVOID {
    if !section.is_null() {
        section.write_unaligned(null_mut());
    }
    if size.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    size.write_unaligned(0);
    super::image_directory_data(base, image, directory, size, section)
}

// RtlImageDirectoryEntryToData has different tagged-base and failure-output
// semantics. Its caller does those checks before sharing this PE lookup.
pub(crate) unsafe fn image_directory_data(
    base: LPVOID,
    image: BOOLEAN,
    directory: u16,
    size: *mut u32,
    section: *mut LPVOID,
) -> LPVOID {
    let nt = ImageNtHeader(base);
    if nt.is_null() {
        return null_mut();
    }
    let Some(prefix) = fetch::<26>(nt as usize, 0) else {
        return null_mut();
    };
    let directory_table: usize = match word(&prefix, 24) {
        0x10b => 96,
        0x20b => 112,
        _ => return null_mut(),
    };
    let offset = directory_table + 8 * usize::from(directory);
    if offset + 8 > word(&prefix, 20) as usize {
        return null_mut();
    }
    let Some(count) = fetch::<4>(nt as usize, 24 + directory_table - 4) else {
        return null_mut();
    };
    if u32::from(directory) >= u32::from_le_bytes(count) {
        return null_mut();
    }
    let Some(entry) = fetch::<8>(nt as usize, 24 + offset) else {
        return null_mut();
    };
    let rva = dword(&entry, 0);
    if rva == 0 {
        return null_mut();
    }
    let Some(headers) = fetch::<4>(nt as usize, 24 + 60) else {
        return null_mut();
    };
    size.write_unaligned(dword(&entry, 4));
    if image != 0 || rva < u32::from_le_bytes(headers) {
        return (base as usize)
            .checked_add(rva as usize)
            .map_or(null_mut(), |p| p as LPVOID);
    }
    ImageRvaToVa(nt, base, rva, section)
}

pub unsafe extern "win64" fn ImageDirectoryEntryToData(
    base: LPVOID,
    image: BOOLEAN,
    directory: u16,
    size: *mut u32,
) -> LPVOID {
    ImageDirectoryEntryToDataEx(base, image, directory, size, null_mut())
}

fn dump_entry(base: usize, stream_type: u32) -> Option<(usize, usize, u32)> {
    let header = fetch::<32>(base, 0)?;
    if &header[..4] != b"MDMP" {
        return None;
    }
    let count = dword(&header, 8);
    let table = dword(&header, 12);
    // The directory and stream RVAs must fit the minidump's 32-bit address space.
    table.checked_add(count.checked_mul(12)?)?;
    for i in 0..count {
        let offset = (table + 12 * i) as usize;
        let entry = fetch::<12>(base, offset)?;
        if dword(&entry, 0) != stream_type {
            continue;
        }
        let length = dword(&entry, 4);
        let rva = dword(&entry, 8);
        rva.checked_add(length)?;
        let data = base.checked_add(rva as usize)?;
        data.checked_add(length as usize)?;
        return Some((base.checked_add(offset)?, data, length));
    }
    None
}

pub unsafe extern "win64" fn MiniDumpReadDumpStream(
    base: LPVOID,
    stream_type: u32,
    directory: *mut LPVOID,
    stream: *mut LPVOID,
    size: *mut u32,
) -> BOOL {
    let Some((entry, data, length)) = dump_entry(base as usize, stream_type) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if !directory.is_null() {
        directory.write_unaligned(entry as LPVOID);
    }
    if !stream.is_null() {
        stream.write_unaligned(data as LPVOID);
    }
    if !size.is_null() {
        size.write_unaligned(length);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_versions_are_stable_and_only_fill_the_supplied_structure() {
        unsafe {
            let mut bytes = [0xccu8; 10];
            let destination = bytes.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(ImagehlpApiVersionEx(destination), destination);
            assert_eq!(bytes, [0xcc, 4, 0, 0, 0, 2, 0, 0, 0, 0xcc]);
            assert_eq!(ImagehlpApiVersionEx(null_mut()), null_mut());
            assert_eq!(ImagehlpApiVersion(), ImagehlpApiVersion());
            assert_eq!(
                ImagehlpApiVersion().cast::<[u16; 4]>().read_unaligned(),
                [4, 0, 2, 0]
            );
            assert_eq!(
                ExtensionApiVersion().cast::<[u16; 4]>().read_unaligned(),
                [5, 5, 5, 0]
            );
        }
    }

    #[test]
    fn image_directories_distinguish_pe32_and_pe32_plus_file_and_mapped_offsets() {
        for (magic, table) in [(0x10bu16, 96usize), (0x20b, 112)] {
            let mut bytes = [0u8; 0x1201];
            let raw = &mut bytes[1..];
            raw[..2].copy_from_slice(b"MZ");
            raw[0x3c] = 0x80;
            raw[0x80..0x84].copy_from_slice(b"PE\0\0");
            raw[0x86] = 1;
            raw[0x88..0x8c].copy_from_slice(&0x12345678u32.to_le_bytes());
            raw[0x94] = (table + 128) as u8;
            let opt = 0x98;
            raw[opt..opt + 2].copy_from_slice(&magic.to_le_bytes());
            raw[opt + 60..opt + 64].copy_from_slice(&0x200u32.to_le_bytes());
            let dir = opt + table;
            raw[dir - 4] = 2;
            raw[dir..dir + 4].copy_from_slice(&0x1010u32.to_le_bytes());
            raw[dir + 4] = 0x28;
            raw[dir + 8] = 0x44;
            raw[dir + 12] = 0x10;
            let sec = dir + 128;
            raw[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes());
            raw[sec + 16..sec + 20].copy_from_slice(&0x100u32.to_le_bytes());
            raw[sec + 20..sec + 24].copy_from_slice(&0x200u32.to_le_bytes());
            unsafe {
                let base = raw.as_mut_ptr().cast::<std::ffi::c_void>();
                let nt = base.byte_add(0x80);
                let mut slots = [0xccu8; 14];
                let size = slots.as_mut_ptr().add(1).cast::<u32>();
                let section = slots.as_mut_ptr().add(5).cast::<LPVOID>();
                assert_eq!(GetTimestampForLoadedLibrary(base), 0x12345678);
                assert_eq!(
                    ImageDirectoryEntryToDataEx(base, 0, 0, size, section),
                    base.byte_add(0x210)
                );
                assert_eq!(size.read_unaligned(), 0x28);
                assert_eq!(section.read_unaligned(), base.byte_add(sec));
                assert_eq!(ImageRvaToSection(nt, base, 0x10ff), base.byte_add(sec));
                assert_eq!(ImageRvaToSection(nt, base, 0x1100), null_mut());
                assert_eq!(
                    ImageRvaToVa(nt, base, 0x1017, section),
                    base.byte_add(0x217)
                );
                assert_eq!(
                    ImageDirectoryEntryToDataEx(base, 1, 0, size, section),
                    base.byte_add(0x1010)
                );
                assert_eq!(section.read_unaligned(), null_mut());
                assert_eq!(
                    ImageDirectoryEntryToData(base, 0, 1, size),
                    base.byte_add(0x44)
                );
                assert_eq!(size.read_unaligned(), 0x10);
                assert_eq!(ImageDirectoryEntryToData(base, 0, 2, size), null_mut());
                assert_eq!(size.read_unaligned(), 0);
                assert_eq!((slots[0], slots[13]), (0xcc, 0xcc));
            }
        }
    }

    #[test]
    fn dump_stream_uses_directory_rvas_and_preserves_outputs_on_failure() {
        let mut dump = [0u8; 81];
        let bytes = &mut dump[1..];
        bytes[..4].copy_from_slice(b"MDMP");
        bytes[8] = 2;
        bytes[12] = 32;
        bytes[32] = 3;
        bytes[44] = 7;
        bytes[48] = 8;
        bytes[52] = 64;
        let mut outputs = [0xccu8; 22];
        unsafe {
            let base = bytes.as_mut_ptr().cast::<std::ffi::c_void>();
            let dir = outputs.as_mut_ptr().add(1).cast::<LPVOID>();
            let ptr = outputs.as_mut_ptr().add(9).cast::<LPVOID>();
            let size = outputs.as_mut_ptr().add(17).cast::<u32>();
            assert_eq!(MiniDumpReadDumpStream(base, 7, dir, ptr, size), TRUE);
            assert_eq!(dir.read_unaligned(), base.byte_add(44));
            assert_eq!(ptr.read_unaligned(), base.byte_add(64));
            assert_eq!(size.read_unaligned(), 8);
            assert_eq!(
                MiniDumpReadDumpStream(base, 7, null_mut(), null_mut(), null_mut()),
                TRUE
            );
            assert_eq!(MiniDumpReadDumpStream(base, 5, dir, ptr, size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            bytes[8..12].fill(0xff);
            assert_eq!(MiniDumpReadDumpStream(base, 7, dir, ptr, size), FALSE);
            assert_eq!(size.read_unaligned(), 8);
            assert_eq!((outputs[0], outputs[21]), (0xcc, 0xcc));
        }
    }
}
