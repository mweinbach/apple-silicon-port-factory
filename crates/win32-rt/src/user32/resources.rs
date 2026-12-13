//! Read only the resource directory from a guest disk file. No code is
//! loaded or mapped while inspecting an icon library or a visual style.
//!
//! Directory traversal follows Wine 12.0-rc2 dlls/user32/exticon.c,
//! Copyright 2000 Juergen Schmied. SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::{file, threads::CloseHandle};
use crate::types::err;
use std::os::unix::fs::FileExt;
use std::sync::Arc;

// Same bound as static cursor resources. A large executable is fine, only
// its resource data directory needs to fit in memory.
pub(super) const MAX_BYTES: usize = 80 * 1024 * 1024;

pub(super) fn open_disk(name: &str) -> Result<Arc<file::FileObj>, u32> {
    let handle = file::create_file(name, 0x8000_0000, 3, file::FILE_ATTRIBUTE_NORMAL)?;
    let object = file::get_file(handle);
    // FileObj retains the descriptor until its last Arc is dropped.
    unsafe { CloseHandle(handle) };
    object
        .filter(|file| file.kind == file::FileKind::Disk)
        .ok_or(err::ERROR_NOT_SUPPORTED)
}

fn word(bytes: &[u8], pos: usize) -> Option<usize> {
    Some(u16::from_le_bytes(bytes.get(pos..pos.checked_add(2)?)?.try_into().ok()?) as usize)
}

fn dword(bytes: &[u8], pos: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(pos..pos.checked_add(4)?)?.try_into().ok()?) as usize)
}

#[derive(Clone, Copy)]
pub(crate) enum Name<'a> {
    Id(u16),
    Text(&'a str),
}

pub(crate) struct Resources {
    bytes: Vec<u8>,
    rva: usize,
}

impl Resources {
    pub(crate) fn open(name: &str) -> Result<Self, u32> {
        let object = open_disk(name)?;
        Self::from_file(object.file()).ok_or(err::ERROR_INVALID_DATA)
    }

    pub(super) fn from_file(file: &std::fs::File) -> Option<Self> {
        let size = usize::try_from(file.metadata().ok()?.len()).ok()?;
        Self::parse(size, |at, out| file.read_exact_at(out, at as u64).ok())
    }

    fn parse(size: usize, read: impl Fn(usize, &mut [u8]) -> Option<()>) -> Option<Self> {
        let mut dos = [0; 64];
        read(0, &mut dos)?;
        if !dos.starts_with(b"MZ") {
            return None;
        }
        let at = dword(&dos, 60)?;
        let mut nt = [0; 24];
        read(at, &mut nt)?;
        if !nt.starts_with(b"PE\0\0") {
            return None;
        }
        let sections = word(&nt, 6)?;
        let optional_size = word(&nt, 20)?;
        let mut header = vec![0; optional_size + sections * 40];
        read(at + 24, &mut header)?;
        let (optional, table) = header.split_at(optional_size);
        let directories = match word(optional, 0)? {
            0x10b => 96,  // PE32
            0x20b => 112, // PE32+
            _ => return None,
        };
        if dword(optional, directories - 4)? < 3 {
            return None;
        }
        let rva = dword(optional, directories + 16)?;
        let len = dword(optional, directories + 20)?;
        if rva == 0 || !(16..=MAX_BYTES).contains(&len) || rva + len > dword(optional, 56)? {
            return None;
        }
        for section in table.chunks_exact(40) {
            let start = dword(section, 12)?;
            let raw_size = dword(section, 16)?;
            if rva < start || rva - start + len > raw_size {
                continue;
            }
            let offset = dword(section, 20)? + (rva - start);
            if offset + len > size {
                return None;
            }
            let mut bytes = vec![0; len];
            read(offset, &mut bytes)?;
            return Some(Self { bytes, rva });
        }
        None
    }

    fn entries(&self, directory: usize) -> Option<&[u8]> {
        let count = word(&self.bytes, directory + 12)? + word(&self.bytes, directory + 14)?;
        let first = directory + 16;
        self.bytes.get(first..first + 8 * count)
    }

    fn matches(&self, entry: &[u8], name: Name<'_>) -> bool {
        let Some(field) = dword(entry, 0) else {
            return false;
        };
        match name {
            Name::Id(id) => field == usize::from(id),
            Name::Text(s) => {
                let Some(at) = field.checked_sub(0x8000_0000) else {
                    return false;
                };
                let Some(len) = word(&self.bytes, at) else {
                    return false;
                };
                let Some(bytes) = self.bytes.get(at + 2..at + 2 + len * 2) else {
                    return false;
                };
                let chars = bytes
                    .chunks_exact(2)
                    .map(|b| u16::from_le_bytes([b[0], b[1]]));
                if s.is_ascii() {
                    len == s.len()
                        && s.bytes()
                            .zip(chars)
                            .all(|(a, b)| b <= 127 && a.eq_ignore_ascii_case(&(b as u8)))
                } else {
                    String::from_utf16(&chars.collect::<Vec<_>>())
                        .is_ok_and(|v| v.to_uppercase() == s.to_uppercase())
                }
            }
        }
    }

    fn children(&self, entry: &[u8]) -> Option<&[u8]> {
        self.entries(dword(entry, 4)?.checked_sub(0x8000_0000)?)
    }

    fn names(&self, ty: Name<'_>) -> Option<&[u8]> {
        let entry = self
            .entries(0)?
            .chunks_exact(8)
            .find(|e| self.matches(e, ty))?;
        self.children(entry)
    }

    pub(super) fn count(&self, ty: Name<'_>) -> usize {
        self.names(ty).map_or(0, |names| names.len() / 8)
    }

    pub(super) fn index(&self, ty: Name<'_>, name: Name<'_>) -> Option<usize> {
        self.names(ty)?
            .chunks_exact(8)
            .position(|e| self.matches(e, name))
    }

    pub(super) fn at(&self, ty: Name<'_>, index: usize) -> Option<&[u8]> {
        let entry = self.names(ty)?.chunks_exact(8).nth(index)?;
        let first_language = self.children(entry)?.get(..8)?;
        let leaf = dword(first_language, 4)?;
        let data = self.bytes.get(leaf..leaf + 16)?;
        let offset = dword(data, 0)?.checked_sub(self.rva)?;
        let len = dword(data, 4)?;
        self.bytes.get(offset..offset + len)
    }

    pub(crate) fn get(&self, ty: Name<'_>, name: Name<'_>) -> Option<&[u8]> {
        self.at(ty, self.index(ty, name)?)
    }
}

#[cfg(test)]
impl Resources {
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        Self::parse(bytes.len(), |at, out| {
            out.copy_from_slice(bytes.get(at..at + out.len())?);
            Some(())
        })
    }
}
