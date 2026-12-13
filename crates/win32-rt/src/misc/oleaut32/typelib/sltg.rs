//! Legacy SLTG type library blocks, name table and help dictionary.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.{c,h} and tools/widl/write_sltg.c.
//! Copyright 1997 Marcus Meissner, 1999 Rein Klazes, 2000 Francois Jacques,
//! 2001 Huw D M Davies for CodeWeavers, 2004 Alastair Bridgewater,
//! 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers,
//! 2015, 2016 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later

mod read;

use super::*;
use std::collections::HashSet;

pub(super) const SIGNATURE: Guid = guid("000204ff-0000-0000-c000-000000000046");
pub(super) const PREFIX: &[u8] = b"\x01CompObj\0dir\0";
pub(super) const TYPE_HEADER: usize = 0x22;
pub(super) const MEMBER_HEADER: usize = 9;
pub(super) const TYPE_TAIL: usize = 0x36;
pub(super) const NAME_HEADER: usize = 0x210;
pub(super) const NONE: u16 = u16::MAX;

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n)?;
        self.0 = tail;
        Some(head)
    }

    fn u16(&mut self) -> Option<u16> {
        word(self.take(2)?, 0)
    }

    fn u32(&mut self) -> Option<u32> {
        dword(self.take(4)?, 0)
    }

    fn guid(&mut self) -> Option<Guid> {
        Some(Guid::from_bytes(self.take(16)?.try_into().ok()?))
    }

    fn sized(&mut self) -> Option<Option<&'a [u8]>> {
        match self.u16()? {
            NONE => Some(None),
            len => Some(Some(self.take(len as usize)?)),
        }
    }

    fn label(&mut self) -> Option<Text> {
        match self.sized()? {
            None => Some(None),
            Some(data) => Some(Some(text(data)?)),
        }
    }
}

fn text(data: &[u8]) -> Option<Arc<str>> {
    if data.is_empty() {
        return Some(Arc::from(""));
    }
    let wide = unsafe { string::mb_to_wide(string::CP_ACP, 0, data).ok()? };
    Some(String::from_utf16(&wide).ok()?.into())
}

struct Block<'a> {
    name: &'a [u8],
    data: &'a [u8],
}

// Physical order follows the one-based directory links, not entry position.
// Requiring a single chain also rules out loops and orphaned type blocks.
fn blocks(bytes: &[u8]) -> Option<Vec<Block<'_>>> {
    let mut cursor = Cursor(bytes);
    if cursor.take(4)? != b"SLTG" {
        return None;
    }
    let count = cursor.u16()?.checked_sub(1)? as usize;
    let pad = cursor.u16()? as usize;
    let index = cursor.u16()? as usize;
    let mut link = cursor.u16()?;
    if count == 0
        || pad != 9
        || index != PREFIX.len() + (count - 1) * 11
        || cursor.guid()? != SIGNATURE
    {
        return None;
    }
    cursor.take(8)?;
    let entries = cursor.take(count * 8)?;
    let names = cursor.take(index)?;
    if !names.starts_with(PREFIX) {
        return None;
    }
    cursor.take(pad)?;
    let mut used = vec![false; count];
    let mut result = Vec::with_capacity(count);
    while link != 0 {
        let slot = (link - 1) as usize;
        if std::mem::replace(used.get_mut(slot)?, true) {
            return None;
        }
        let entry = slice(entries, slot * 8, 8)?;
        let start = word(entry, 4)? as usize;
        let names = names.get(start..)?;
        let end = names.iter().take(11).position(|&b| b == 0)?;
        let data = cursor.take(dword(entry, 0)? as usize)?;
        link = word(entry, 6)?;
        result.push(Block {
            name: &names[..end],
            data,
        });
    }
    (result.len() == count).then_some(result)
}

struct TypeBlock<'a> {
    data: &'a [u8],
    name: u16,
    help: &'a [u8],
    context: u32,
    id: Guid,
    kind: u16,
}

struct Reader<'a> {
    lib: Library,
    count: usize,
    names: &'a [u8],
    cache: HashMap<u16, Arc<str>>,
    external: HashMap<(u16, u32), u32>,
    dictionary: &'a [u8],
    max_help: usize,
    // Limit the expansion of repeated references, nested descriptors and
    // Huffman-coded help streams before handing any data to COM.
    budget: usize,
    work: usize,
}

pub(super) fn parse(bytes: &[u8]) -> Option<Library> {
    let mut entries = blocks(bytes)?;
    let directory = entries.pop()?;
    if directory.name != b"dir" {
        return None;
    }
    let mut cursor = Cursor(directory.data);
    if cursor.u16()? != 0x51cc {
        return None;
    }
    cursor.take(2)?;
    let name = cursor.u16()?;
    cursor.sized()?;
    let description = cursor.label()?;
    let help_file = cursor.label()?;
    let context = cursor.u32()?;
    let syskind = u32::from(cursor.u16()?);
    let lcid = u32::from(cursor.u16()?);
    if !matches!(syskind, SYS_WIN16 | SYS_WIN32 | SYS_WIN64) {
        return None;
    }
    cursor.take(4)?;
    let attr = LibAttr {
        syskind,
        lcid,
        flags: cursor.u16()? | 8, // LIBFLAG_FHASDISKIMAGE
        major: cursor.u16()?,
        minor: cursor.u16()?,
        guid: cursor.guid()?,
    };
    cursor.take(0x40)?;
    let count = cursor.u16()? as usize;
    if count != entries.len() {
        return None;
    }
    let mut types = Vec::with_capacity(count);
    for entry in entries {
        if cursor.sized()?? != entry.name {
            return None;
        }
        cursor.sized()?;
        cursor.take(2)?;
        let name = cursor.u16()?;
        let len = cursor.u16()? as usize;
        let help = cursor.take(len)?;
        cursor.take(2)?;
        let context = cursor.u32()?;
        cursor.take(2)?;
        types.push(TypeBlock {
            data: entry.data,
            name,
            help,
            context,
            id: cursor.guid()?,
            kind: cursor.u16()?,
        });
    }
    let table = cursor.u32()? as usize;
    let max_help = cursor.u16()? as usize;
    let len = cursor.u32()? as usize;
    let dictionary = cursor.take(len)?;
    if directory.data.len() - cursor.0.len() > table {
        return None;
    }
    let base = match word(directory.data, table)? {
        NONE => table,
        0x0200 => table + 0x20,
        _ => return None,
    };
    let size = dword(directory.data, base + NAME_HEADER - 4)? as usize;
    let names = slice(directory.data, base + NAME_HEADER, size)?;
    let doc = Documentation {
        name: None,
        description,
        context,
    };
    let mut reader = Reader {
        lib: Library::new(attr, doc, Vec::with_capacity(count)),
        count,
        names,
        dictionary,
        max_help,
        cache: HashMap::new(),
        external: HashMap::new(),
        budget: 64 * 1024 * 1024,
        work: 64 * 1024 * 1024,
    };
    reader.lib.help_file = help_file;
    reader.lib.doc.name = reader.name(name)?;
    for ty in types {
        let info = reader.info(ty)?;
        reader.lib.types.push(info);
    }
    Some(reader.lib)
}

impl Reader<'_> {
    fn charge(&mut self, n: usize) -> Option<()> {
        self.budget = self.budget.checked_sub(n)?;
        Some(())
    }

    fn name(&mut self, offset: u16) -> Option<Text> {
        if offset == NONE {
            return Some(None);
        }
        if let Some(name) = self.cache.get(&offset) {
            return Some(Some(name.clone()));
        }
        let rest = self.names.get(offset as usize + 8..)?;
        let end = rest.iter().take(u16::MAX as usize).position(|&b| b == 0)?;
        self.charge(end * 3 + size_of::<Arc<str>>())?;
        let value = text(&rest[..end])?;
        self.cache.insert(offset, value.clone());
        Some(Some(value))
    }

    // Each internal node has a three-byte encoding. A one bit advances to the
    // next node, a zero jumps to an absolute big-endian dictionary offset.
    fn help(&mut self, stream: &[u8]) -> Option<Text> {
        if stream.is_empty() {
            return Some(None);
        }
        if self.dictionary.first() != Some(&0x80) {
            return None;
        }
        let mut value = Vec::new();
        let mut node = 0usize;
        for byte in stream {
            for bit in (0..8).rev() {
                self.work = self.work.checked_sub(1)?;
                let code = slice(self.dictionary, node, 3)?;
                node = if byte & (1 << bit) != 0 {
                    node + 3
                } else {
                    u16::from_be_bytes([code[1], code[2]]) as usize
                };
                if *self.dictionary.get(node)? == 0x80 {
                    continue;
                }
                let rest = self.dictionary.get(node + 1..)?;
                let length = rest.iter().take(self.max_help + 1).position(|&b| b == 0)?;
                if length == 0 {
                    return Some(Some(text(&value)?));
                }
                if !value.is_empty() {
                    value.push(b' ');
                }
                if value.len() + length > self.max_help {
                    return None;
                }
                self.charge(length * 3 + 1)?;
                value.extend(&rest[..length]);
                node = 0;
            }
        }
        // An exhausted byte stream is valid only at a dictionary boundary.
        if node == 0 {
            Some(Some(text(&value)?))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests;
