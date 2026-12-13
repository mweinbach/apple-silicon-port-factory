//! Read the version resource from an already open guest file.
//! Offsets follow the Microsoft PE/COFF specification. Read just headers,
//! directory entries and the selected VS_VERSION_INFO, even for large files.
use crate::types::err::ERROR_FILE_NOT_FOUND;
use std::fs::File;
use std::os::unix::fs::FileExt;

pub(super) const ERROR_FILE_INVALID: u32 = 1006;

fn read(file: &File, offset: u64, dst: &mut [u8]) -> Result<(), u32> {
    file.read_exact_at(dst, offset).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            ERROR_FILE_INVALID
        } else {
            ERROR_FILE_NOT_FOUND
        }
    })
}

fn word(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn dword(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

fn bytes<const N: usize>(file: &File, offset: u64) -> Result<[u8; N], u32> {
    let mut result = [0; N];
    read(file, offset, &mut result)?;
    Ok(result)
}

fn header(file: &File) -> Result<(u64, usize, usize), u32> {
    let dos = bytes::<64>(file, 0)?;
    if &dos[0..2] != b"MZ" {
        return Err(ERROR_FILE_INVALID);
    }
    let pe = u64::from(dword(&dos, 60));
    let coff = bytes::<24>(file, pe)?;
    let sections = usize::from(word(&coff, 6));
    // The PE loader supports at most 96 image sections.
    if pe < 64 || &coff[0..4] != b"PE\0\0" || !(1..=96).contains(&sections) {
        return Err(ERROR_FILE_INVALID);
    }
    Ok((pe + 24, usize::from(word(&coff, 20)), sections))
}

struct Resources<'a> {
    file: &'a File,
    root: u64,
    size: u32,
}

impl Resources<'_> {
    fn offset(&self, offset: u32, count: u32) -> Result<u64, u32> {
        if offset.checked_add(count).is_none_or(|end| end > self.size) {
            return Err(ERROR_FILE_INVALID);
        }
        Ok(self.root + u64::from(offset))
    }

    // Numeric resource IDs are preferred in the given order. The name
    // and language levels permit a fallback when the preferred ID is absent.
    fn entry(&self, dir: u32, ids: &[u32], fallback: bool, subdir: bool) -> Result<u32, u32> {
        let pos = self.offset(dir, 16)?;
        let head = bytes::<16>(self.file, pos)?;
        let count = u32::from(word(&head, 12)) + u32::from(word(&head, 14));
        let size = count * 8; // At most two u16 counts of eight-byte entries.
        let entries = self.offset(dir + 16, size)?;
        let mut table = vec![0; size as usize];
        read(self.file, entries, &mut table)?;
        let mut result = None;
        let mut rank = ids.len() + usize::from(fallback);
        for entry in table.chunks_exact(8) {
            let key = dword(entry, 0);
            let priority = ids.iter().position(|id| *id == key).unwrap_or(ids.len());
            if priority < rank {
                rank = priority;
                result = Some(dword(entry, 4));
            }
        }
        let value = result.ok_or(ERROR_FILE_INVALID)?;
        if (value & 0x8000_0000 != 0) != subdir {
            return Err(ERROR_FILE_INVALID);
        }
        Ok(value & 0x7fff_ffff)
    }
}

/// Read the selected VS_VERSION_INFO without moving the file cursor.
/// MSI passes its explicit language order. Version.dll passes the current
/// thread's preferences or the neutral fallback list for its Ex variants.
pub(crate) fn version_resource(file: &File, preferred: &[u32]) -> Result<Vec<u8>, u32> {
    let file_len = file.metadata().map_err(|_| ERROR_FILE_NOT_FOUND)?.len();
    let (optional, size, count) = header(file)?;
    let magic = bytes::<2>(file, optional)?;
    let directories = match word(&magic, 0) {
        0x10b => 96,  // PE32
        0x20b => 112, // PE32+
        _ => return Err(ERROR_FILE_INVALID),
    };
    if size < directories + 24 {
        return Err(ERROR_FILE_INVALID);
    }
    let nrva = bytes::<4>(file, optional + directories as u64 - 4)?;
    let resource = bytes::<8>(file, optional + directories as u64 + 16)?;
    let root_rva = dword(&resource, 0);
    let extent = dword(&resource, 4);
    if dword(&nrva, 0) <= 2 || root_rva == 0 || root_rva.checked_add(extent).is_none() {
        return Err(ERROR_FILE_INVALID);
    }
    let mut sections = vec![0; 40 * count];
    read(file, optional + size as u64, &mut sections)?;
    let file_offset = |rva: u32, length: u32| {
        sections
            .chunks_exact(40)
            .find_map(|s| {
                let delta = rva.checked_sub(dword(s, 12))?;
                if delta.checked_add(length)? > dword(s, 16) {
                    return None;
                }
                let position = u64::from(dword(s, 20)) + u64::from(delta);
                (position + u64::from(length) <= file_len).then_some(position)
            })
            .ok_or(ERROR_FILE_INVALID)
    };
    let resources = Resources {
        file,
        root: file_offset(root_rva, extent)?,
        size: extent,
    };
    let names = resources.entry(0, &[16], false, true)?;
    let languages = resources.entry(names, &[1], true, true)?;
    let entry = resources.entry(languages, preferred, true, false)?;
    let data = bytes::<16>(file, resources.offset(entry, 16)?)?;
    let rva = dword(&data, 0);
    let length = dword(&data, 4);
    if length < 6 || rva.checked_add(length).is_none() {
        return Err(ERROR_FILE_INVALID);
    }
    let offset = file_offset(rva, length)?;
    let first = bytes::<6>(file, offset)?;
    let size = word(&first, 0);
    if size < 6 || u32::from(size) > length || word(&first, 4) != 0 {
        return Err(ERROR_FILE_INVALID);
    }
    // wLength bounds the complete tree to 65535 bytes. Resource size or
    // file length may be much larger, and neither controls this allocation.
    let mut block = vec![0; usize::from(size)];
    read(file, offset, &mut block)?;
    if block[..6] != first
        || !block[6..].starts_with(
            &"VS_VERSION_INFO\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
    {
        return Err(ERROR_FILE_INVALID);
    }
    Ok(block)
}
