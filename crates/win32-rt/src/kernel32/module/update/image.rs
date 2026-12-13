//! Bounded PE32 and PE32+ resource editor. Preserve unrelated section
//! bytes and offsets. Grow an isolated resource section only at the end
//! of an unsigned file, or add a read-only section using empty header
//! space. Signed, managed, packed and mixed-purpose layouts fail closed.
//! Layout from Microsoft PE/COFF, Resource Data. Checksum algorithm
//! adapted from Wine 12.0-rc2 dlls/imagehlp/modify.c, Copyright 1998
//! Patrik Stridvall. SPDX-License-Identifier: LGPL-2.1-or-later.
use super::tree::Tree;

pub(super) const MAX_FILE: usize = 256 * 1024 * 1024;
pub(super) const BAD: u32 = 193;
pub(super) const LARGE: u32 = 8;
pub(super) const UNSUPPORTED: u32 = 50;

pub(super) fn word(bytes: &[u8], offset: usize) -> Result<u16, u32> {
    Ok(u16::from_le_bytes(
        bytes
            .get(offset..offset + 2)
            .ok_or(BAD)?
            .try_into()
            .unwrap(),
    ))
}
pub(super) fn dword(bytes: &[u8], offset: usize) -> Result<u32, u32> {
    Ok(u32::from_le_bytes(
        bytes
            .get(offset..offset + 4)
            .ok_or(BAD)?
            .try_into()
            .unwrap(),
    ))
}
pub(super) fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}
pub(super) fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn align(n: usize, a: usize) -> Result<usize, u32> {
    let value = (n + a - 1) & !(a - 1);
    if value > u32::MAX as usize {
        return Err(LARGE);
    }
    Ok(value)
}

#[derive(Clone, Copy)]
struct Section {
    header: usize,
    rva: usize,
    extent: usize,
    pos: usize,
    size: usize,
}

struct Layout {
    optional: usize,
    directory: usize,
    last_header: usize,
    header_limit: usize,
    resource: Option<Section>,
    raw_end: usize,
    image_end: usize,
    file_align: usize,
    section_align: usize,
}

impl Layout {
    fn parse(bytes: &[u8]) -> Result<Self, u32> {
        if bytes.len() > MAX_FILE {
            return Err(LARGE);
        }
        if bytes.get(..2) != Some(b"MZ") {
            return Err(BAD);
        }
        let pe = dword(bytes, 60)? as usize;
        if pe < 64 || dword(bytes, pe)? != 0x4550 {
            return Err(BAD);
        }
        let optional = pe + 24;
        let n = word(bytes, pe + 6)? as usize;
        let size = word(bytes, pe + 20)? as usize;
        let offset = match word(bytes, optional)? {
            0x20b => 112,
            0x10b => 96,
            _ => return Err(BAD),
        };
        let directory = optional + offset;
        let count = dword(bytes, directory - 4)? as usize;
        if !(1..=96).contains(&n) || !(3..=16).contains(&count) || size < offset + count * 8 {
            return Err(BAD);
        }
        // Security directory uses file offsets. No Authenticode or CLR
        // re-signing is available. Never invalidate either kind of signature.
        for idx in [4, 14] {
            if idx < count
                && (dword(bytes, directory + 8 * idx)? != 0
                    || dword(bytes, directory + 8 * idx + 4)? != 0)
            {
                return Err(UNSUPPORTED);
            }
        }
        let section_align = dword(bytes, optional + 32)? as usize;
        let file_align = dword(bytes, optional + 36)? as usize;
        let header_limit = dword(bytes, optional + 60)? as usize;
        let last_header = optional + size + n * 40;
        if last_header > header_limit
            || header_limit > bytes.len()
            || !file_align.is_power_of_two()
            || !section_align.is_power_of_two()
            || !(512..=65536).contains(&file_align)
            || section_align < file_align
            || header_limit % file_align != 0
        {
            return Err(BAD);
        }
        let root = dword(bytes, directory + 16)? as usize;
        let length = dword(bytes, directory + 20)? as usize;
        if (root == 0) != (length == 0) {
            return Err(BAD);
        }
        let mut resource = None;
        let mut sections = Vec::<Section>::new();
        let mut raw_end = header_limit;
        let mut image_end = align(header_limit, section_align)?;

        for i in 0..n {
            let header = optional + size + i * 40;
            let virtual_size = dword(bytes, header + 8)? as usize;
            let rva = dword(bytes, header + 12)? as usize;
            let size = dword(bytes, header + 16)? as usize;
            let pos = dword(bytes, header + 20)? as usize;
            let extent = virtual_size.max(size);
            if rva < header_limit
                || rva % section_align != 0
                || rva + extent > u32::MAX as usize
                || (size != 0
                    && (pos < header_limit
                        || pos % file_align != 0
                        || size % file_align != 0
                        || pos + size > bytes.len()))
            {
                return Err(BAD);
            }
            if sections.iter().any(|s| {
                (rva < s.rva + s.extent && s.rva < rva + extent)
                    || (size != 0 && s.size != 0 && pos < s.pos + s.size && s.pos < pos + size)
            }) {
                return Err(BAD);
            }
            let sec = Section {
                header,
                rva,
                extent,
                pos,
                size,
            };
            if size != 0 {
                raw_end = raw_end.max(pos + size);
            }
            image_end = image_end.max(align(rva + extent, section_align)?);
            let empty = length == 0 && &bytes[header..header + 8] == b".rsrc\0\0\0" && size != 0;
            if root == rva || empty {
                if length > size || resource.is_some() {
                    return Err(BAD);
                }
                let flags = dword(bytes, header + 36)?;
                if flags & (0x20000000 | 0x80000000 | 0x20) != 0
                    || flags & 0x40000040 != 0x40000040
                    || &bytes[header..header + 8] != b".rsrc\0\0\0"
                    || bytes[pos + length..pos + size].iter().any(|&v| v != 0)
                {
                    return Err(UNSUPPORTED);
                }
                let entry = dword(bytes, optional + 16)? as usize;
                if (rva..rva + extent).contains(&entry) {
                    return Err(UNSUPPORTED);
                }

                for idx in 0..count {
                    if idx == 2 || idx == 4 {
                        continue;
                    }
                    let start = dword(bytes, directory + 8 * idx)? as usize;
                    let len = dword(bytes, directory + 8 * idx + 4)? as usize;
                    if start != 0 && start < rva + extent && start + len.max(1) > rva {
                        return Err(UNSUPPORTED);
                    }
                }
                resource = Some(sec);
            }
            sections.push(sec);
        }
        if root != 0 && resource.is_none() {
            return Err(UNSUPPORTED);
        }
        if (dword(bytes, optional + 56)? as usize) < image_end {
            return Err(BAD);
        }
        Ok(Self {
            optional,
            directory,
            last_header,
            header_limit,
            resource,
            raw_end,
            image_end,
            file_align,
            section_align,
        })
    }

    fn place(&self, bytes: &mut Vec<u8>, tree: &Tree) -> Result<(), u32> {
        let off = self.directory + 16;
        if tree.is_empty() {
            if let Some(section) = self.resource {
                bytes[section.pos..section.pos + section.size].fill(0);
            }
            put32(bytes, off, 0);
            put32(bytes, off + 4, 0);
            return Ok(());
        }
        let rva = self.resource.map_or(self.image_end, |s| s.rva);
        let payload = tree.encode(rva as u32)?;
        let padded = align(payload.len(), self.file_align)?;
        let (header, pos, original) = match self.resource {
            Some(s) => {
                let raw_last = s.pos + s.size == bytes.len();
                let virtual_last = align(s.rva + s.extent, self.section_align)? == self.image_end;
                if padded > s.size && (!raw_last || !virtual_last) {
                    return Err(UNSUPPORTED);
                }
                (s.header, s.pos, s.size)
            }
            None => {
                let count = word(bytes, self.optional - 18)?;
                if count >= 96
                    || self.raw_end != bytes.len()
                    || self.last_header + 40 > self.header_limit
                    || bytes[self.last_header..self.last_header + 40]
                        .iter()
                        .any(|&b| b != 0)
                {
                    return Err(UNSUPPORTED);
                }
                let header = self.last_header;
                bytes[header..header + 8].copy_from_slice(b".rsrc\0\0\0");
                put32(bytes, header + 12, rva as u32);

                put32(bytes, header + 20, self.raw_end as u32);
                put32(bytes, header + 36, 0x40000040);
                put16(bytes, self.optional - 18, count + 1);
                (header, self.raw_end, 0)
            }
        };
        let size = padded.max(original);
        if pos + size > MAX_FILE {
            return Err(LARGE);
        }
        let initialized = dword(bytes, self.optional + 8)?
            .checked_add((size - original) as u32)
            .ok_or(LARGE)?;
        let image = align(rva + size, self.section_align)? as u32;
        let old_image = dword(bytes, self.optional + 56)?;
        if pos + size > bytes.len() {
            bytes
                .try_reserve(pos + size - bytes.len())
                .map_err(|_| LARGE)?;
            bytes.resize(pos + size, 0);
        }
        bytes[pos..pos + payload.len()].copy_from_slice(&payload);
        bytes[pos + payload.len()..pos + size].fill(0);
        put32(bytes, header + 8, payload.len() as u32);
        put32(bytes, header + 16, size as u32);
        put32(bytes, self.optional + 8, initialized);
        put32(bytes, self.optional + 56, image.max(old_image));
        put32(bytes, off, rva as u32);
        put32(bytes, off + 4, payload.len() as u32);
        Ok(())
    }
}

pub(super) struct Image {
    bytes: Vec<u8>,
    layout: Layout,
    pub(super) tree: Tree,
    pub(super) changed: bool,
}

impl Image {
    pub(super) fn parse(bytes: Vec<u8>, clear: bool) -> Result<Self, u32> {
        let layout = Layout::parse(&bytes)?;
        let length = dword(&bytes, layout.directory + 20)? as usize;
        let mut tree = Tree::default();
        if let Some(sec) = layout.resource.filter(|_| length != 0) {
            let current = Tree::parse(&bytes[sec.pos..sec.pos + length], sec.rva as u32)?;
            if !clear {
                tree = current;
            }
        }
        Ok(Self {
            bytes,
            layout,
            tree,
            changed: clear && length != 0,
        })
    }

    pub(super) fn finish(mut self) -> Result<Vec<u8>, u32> {
        self.layout.place(&mut self.bytes, &self.tree)?;
        let field = self.layout.optional + 64;

        if dword(&self.bytes, field)? != 0 {
            put32(&mut self.bytes, field, 0);
            let mut sum = 0u32;
            for pair in self.bytes.chunks(2) {
                sum += u16::from_le_bytes([pair[0], pair.get(1).copied().unwrap_or(0)]) as u32;
                sum = (sum & 65535) + (sum >> 16);
            }
            sum = (sum & 65535) + (sum >> 16);
            let result = sum + self.bytes.len() as u32;
            put32(&mut self.bytes, field, result);
        }
        // Never commit an output we cannot reopen and validate.
        let checked = Self::parse(self.bytes, false)?;
        if !checked.tree.same_entries(&self.tree) {
            return Err(BAD);
        }
        Ok(checked.bytes)
    }
}

#[cfg(test)]
pub(super) fn sample(pe64: bool) -> Vec<u8> {
    let mut bytes = vec![0u8; 1024];
    bytes[..2].copy_from_slice(b"MZ");
    put32(&mut bytes, 60, 64);
    bytes[64..68].copy_from_slice(b"PE\0\0");
    put16(&mut bytes, 68, if pe64 { 0x8664 } else { 0x14c });
    put16(&mut bytes, 70, 1);
    let optional = 88;
    let length = if pe64 { 240 } else { 224 };
    put16(&mut bytes, 84, length as u16);
    put16(&mut bytes, 86, 0x2002);
    put16(&mut bytes, optional, if pe64 { 0x20b } else { 0x10b });
    put32(&mut bytes, optional + 8, 512);
    put32(&mut bytes, optional + 32, 4096);
    put32(&mut bytes, optional + 36, 512);
    put32(&mut bytes, optional + 56, 8192);
    put32(&mut bytes, optional + 60, 512);
    put32(&mut bytes, optional + 64, 1);
    put32(&mut bytes, optional + length - 132, 16);
    let h = optional + length;
    bytes[h..h + 8].copy_from_slice(b".data\0\0\0");
    put32(&mut bytes, h + 8, 512);
    put32(&mut bytes, h + 12, 4096);

    put32(&mut bytes, h + 16, 512);
    put32(&mut bytes, h + 20, 512);
    put32(&mut bytes, h + 36, 0x40000040);
    bytes[512..].fill(0x5a);
    bytes
}

#[cfg(test)]
mod tests {
    use super::super::tree::Key;
    use super::*;
    #[test]
    fn grow_replace_and_remove_preserve_unrelated_data() {
        for wide in [false, true] {
            let original = sample(wide);
            let mut image = Image::parse(original.clone(), false).unwrap();
            assert!(!image.changed);
            image
                .tree
                .edit(Key::Id(10), Key::Id(1), 0, Some(vec![1, 2]))
                .unwrap();
            let result = image.finish().unwrap();
            assert_eq!(word(&result, 70), Ok(2));
            assert_eq!(result.len(), 1536);
            assert_eq!(&result[512..1024], &original[512..]);
            assert_ne!(dword(&result, 152), Ok(1));
            let mut image = Image::parse(result, false).unwrap();
            image
                .tree
                .edit(Key::Id(10), Key::Id(1), 0, Some(vec![0xab; 5300]))
                .unwrap();
            let long = image.finish().unwrap();
            assert_eq!(dword(&long, 144), Ok(16384));
            let empty = Image::parse(long, true).unwrap();
            assert!(empty.changed);
            let result = empty.finish().unwrap();
            assert!(result[1024..].iter().all(|&b| b == 0));
            assert_eq!(&result[512..1024], &original[512..]);
            assert!(Image::parse(result, false).unwrap().tree.is_empty());
        }
    }

    #[test]
    fn signed_images_overlays_and_invalid_sections_are_never_rewritten() {
        let mut signed = sample(true);
        put32(&mut signed, 88 + 112 + 32, 1024);
        assert!(matches!(Image::parse(signed, false), Err(UNSUPPORTED)));
        let mut overlay = sample(true);
        overlay.push(0xff);
        let mut image = Image::parse(overlay, false).unwrap();
        image
            .tree
            .edit(Key::Id(1), Key::Id(2), 0, Some(vec![9]))
            .unwrap();
        assert!(matches!(image.finish(), Err(UNSUPPORTED)));

        let mut invalid = sample(true);
        put32(&mut invalid, 88 + 240 + 20, u32::MAX);
        assert!(matches!(Image::parse(invalid, false), Err(BAD)));
        let original = sample(true);
        for length in 0..original.len() {
            assert!(Image::parse(original[..length].to_vec(), false).is_err());
        }
    }
}
