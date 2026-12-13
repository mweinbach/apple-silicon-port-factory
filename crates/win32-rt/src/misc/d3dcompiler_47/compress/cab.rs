//! BSCD stores each shader part as a CAB file named S + FourCC + a
//! little-endian base-64 shader index with digit zero at '!'. These are
//! archive identifiers, never paths. No file callbacks or disk access.
//! CFHEADER, CFFOLDER, CFFILE and CFDATA follow Microsoft [MS-CAB] 2.2.

use super::{lzx::Lzx, Entry, MAX_OUTPUT};
use crate::misc::cabinet::{
    cab_checksum, mszip_compress_block, mszip_decompress_block_exact, CB_MAX_CHUNK, TCOMP_TYPE_LZX,
    TCOMP_TYPE_MSZIP, TCOMP_TYPE_NONE,
};
use crate::strings::le_u32;

fn word(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?))
}
fn put16(dst: &mut Vec<u8>, value: u16) {
    dst.extend_from_slice(&value.to_le_bytes());
}
fn put32(dst: &mut Vec<u8>, value: usize) {
    dst.extend_from_slice(&(value as u32).to_le_bytes());
}

pub(super) fn encode(entries: &[Entry<'_>]) -> Option<Vec<u8>> {
    let count = u16::try_from(entries.len()).ok()?;
    let mut cabinet = vec![0; 44];
    cabinet[..4].copy_from_slice(b"MSCF");
    cabinet[16..20].copy_from_slice(&44u32.to_le_bytes());
    cabinet[24..28].copy_from_slice(&[3, 1, 1, 0]); // version 1.3, one folder
    cabinet[28..30].copy_from_slice(&count.to_le_bytes());
    cabinet[42..44].copy_from_slice(&TCOMP_TYPE_MSZIP.to_le_bytes());
    let mut raw = Vec::new();
    for part in entries {
        if raw.len().checked_add(part.data.len())? > MAX_OUTPUT {
            return None;
        }
        put32(&mut cabinet, part.data.len());
        put32(&mut cabinet, raw.len());
        put16(&mut cabinet, 0); // folder
        put16(&mut cabinet, 0x21); // 1980-01-01
        put16(&mut cabinet, 0);
        put16(&mut cabinet, 0x20); // archive
        cabinet.push(b'S');
        cabinet.extend_from_slice(&part.tag);
        let mut index = part.index;
        loop {
            cabinet.push(b'!' + (index & 63) as u8);
            index >>= 6;
            if index == 0 {
                break;
            }
        }
        cabinet.push(0);
        raw.extend_from_slice(part.data);
    }
    let data_start = cabinet.len() as u32;
    let blocks = u16::try_from(raw.len().div_ceil(CB_MAX_CHUNK)).ok()?;
    cabinet[36..40].copy_from_slice(&data_start.to_le_bytes());
    cabinet[40..42].copy_from_slice(&blocks.to_le_bytes());

    for block in raw.chunks(CB_MAX_CHUNK) {
        let packed = mszip_compress_block(block).ok()?;
        let size = u16::try_from(packed.len()).ok()?;
        let checksum = cab_checksum(&packed, size as u32 | (block.len() as u32) << 16);
        cabinet.extend_from_slice(&checksum.to_le_bytes());
        put16(&mut cabinet, size);
        put16(&mut cabinet, block.len() as u16);
        cabinet.extend_from_slice(&packed);
    }
    let size = u32::try_from(cabinet.len()).ok()?;
    cabinet[8..12].copy_from_slice(&size.to_le_bytes());
    Some(cabinet)
}

fn decode_name(bytes: &[u8]) -> Option<([u8; 4], u32)> {
    if !(6..=11).contains(&bytes.len()) || bytes[0] != b'S' {
        return None;
    }
    let tag = bytes[1..5].try_into().ok()?;
    let mut index = 0u32;
    for &ch in bytes[5..].iter().rev() {
        let digit = ch.checked_sub(b'!')?;
        if digit > 63 {
            return None;
        }
        index = index.checked_mul(64)? + digit as u32;
    }
    Some((tag, index))
}

pub(super) struct Folder {
    pub(super) bytes: Vec<u8>,
    pub(super) parts: Vec<([u8; 4], u32, std::ops::Range<usize>)>,
}

fn decode_folder(
    data: &[u8],
    start: &mut usize,
    n: usize,
    reserved: usize,
    compression: u16,
    budget: &mut usize,
) -> Option<Vec<u8>> {
    let mut lzx = match compression {
        TCOMP_TYPE_NONE | TCOMP_TYPE_MSZIP => None,
        x if x & 0xff == TCOMP_TYPE_LZX => Some(Lzx::new((x >> 8) as usize)?),
        _ => return None,
    };
    let mut raw = Vec::new();
    for _ in 0..n {
        let checksum = le_u32(data, *start)?;
        let stored = word(data, *start + 4)? as usize;
        let expanded = word(data, *start + 6)? as usize;
        if !(1..=CB_MAX_CHUNK).contains(&expanded) || stored > CB_MAX_CHUNK + 6144 {
            return None;
        }
        *budget = budget.checked_sub(expanded)?;
        let header = data.get(*start + 4..*start + 8 + reserved)?;
        *start += 8 + reserved;
        let packed = data.get(*start..*start + stored)?;
        *start += stored;
        if checksum != 0 && cab_checksum(header, cab_checksum(packed, 0)) != checksum {
            return None;
        }
        raw.try_reserve(expanded).ok()?;

        match compression {
            TCOMP_TYPE_NONE if stored == expanded => raw.extend_from_slice(packed),
            TCOMP_TYPE_MSZIP => {
                let history = &raw[raw.len().saturating_sub(CB_MAX_CHUNK)..];
                let bytes = mszip_decompress_block_exact(packed, expanded, history).ok()?;
                raw.extend_from_slice(&bytes);
            }
            _ => lzx.as_mut()?.frame(packed, expanded, &mut raw)?,
        }
    }
    if let Some(state) = lzx {
        state.finish(&mut raw)?;
    }
    Some(raw)
}

pub(super) fn decode(data: &[u8]) -> Option<Vec<Folder>> {
    if data.get(..4)? != b"MSCF"
        || le_u32(data, 8)? as usize != data.len()
        || word(data, 24)? != 0x103
        || word(data, 30)? & !4 != 0
    {
        return None;
    }
    let folder_count = word(data, 26)? as usize;
    let file_count = word(data, 28)? as usize;
    let mut file = le_u32(data, 16)? as usize;
    let (table, folder_reserved, block_reserved) = if word(data, 30)? == 4 {
        (
            40 + word(data, 36)? as usize,
            *data.get(38)? as usize,
            *data.get(39)? as usize,
        )
    } else {
        (36, 0, 0)
    };
    if table + (8 + folder_reserved) * folder_count > file || file + file_count * 23 > data.len() {
        return None;
    }
    let mut folders = (0..folder_count)
        .map(|_| Folder {
            bytes: Vec::new(),
            parts: Vec::new(),
        })
        .collect::<Vec<_>>();
    for _ in 0..file_count {
        let size = le_u32(data, file)? as usize;
        let start = le_u32(data, file + 4)? as usize;
        let folder = folders.get_mut(word(data, file + 8)? as usize)?;
        file += 16;
        let len = data.get(file..)?.iter().take(12).position(|&v| v == 0)?;
        let (tag, index) = decode_name(&data[file..file + len])?;
        file += len + 1;
        if folder
            .parts
            .last()
            .is_some_and(|(_, _, range)| range.end > start)
        {
            return None;
        }
        folder.parts.push((tag, index, start..start + size));
    }
    let mut budget = MAX_OUTPUT;
    for (i, folder) in folders.iter_mut().enumerate() {
        let off = table + (8 + folder_reserved) * i;
        let mut start = le_u32(data, off)? as usize;
        if start < file || start > data.len() {
            return None;
        }
        folder.bytes = decode_folder(
            data,
            &mut start,
            word(data, off + 4)? as usize,
            block_reserved,
            word(data, off + 6)?,
            &mut budget,
        )?;
        if folder
            .parts
            .last()
            .is_some_and(|(_, _, range)| range.end > folder.bytes.len())
        {
            return None;
        }
        file = start;
    }
    (file == data.len()).then_some(folders)
}
