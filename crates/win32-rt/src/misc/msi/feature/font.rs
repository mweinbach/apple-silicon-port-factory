//! Installer version queries for TrueType and CFF OpenType fonts.
//! Adapted from Wine 12.0-rc2 dlls/msi/font.c, Copyright 2004-2005
//! Aric Stewart for CodeWeavers, LGPL-2.1-or-later. Table offsets and
//! the name ID 5 format follow the Microsoft OpenType specification.
use super::*;
use drive::{read, FileVersion};
use std::fs::File;

fn word(b: &[u8], at: usize) -> usize {
    usize::from(u16::from_be_bytes([b[at], b[at + 1]]))
}

fn numbers(value: &str) -> Option<[u16; 4]> {
    let text = value.split(';').next()?.trim();
    let start = text.find(|ch: char| ch.is_ascii_digit())?;
    let (major, minor) = text[start..].split_once('.')?;
    let minor = minor.split_ascii_whitespace().next()?;
    if !minor.as_bytes().iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some([major.parse().ok()?, minor.parse().ok()?, 0, 0])
}

pub(super) fn version(file: &File) -> Result<FileVersion, u32> {
    // The signature was checked by the caller. Only the table count
    // controls this allocation, at most 65535 records of 16 bytes each.
    let mut count = [0; 2];
    read(file, 4, &mut count)?;
    let mut records = vec![0; word(&count, 0) * 16];
    read(file, 12, &mut records)?;
    let name = records
        .chunks_exact(16)
        .find(|r| &r[..4] == b"name")
        .ok_or(ERROR_FILE_INVALID)?;
    let long = |i: usize| {
        u64::from(u32::from_be_bytes([
            name[i],
            name[i + 1],
            name[i + 2],
            name[i + 3],
        ]))
    };
    let (base, extent) = (long(8), long(12));
    if base < (12 + records.len()) as u64
        || extent < 6
        || base + extent > file.metadata().map_err(|_| ERROR_FILE_NOT_FOUND)?.len()
    {
        return Err(ERROR_FILE_INVALID);
    }
    let mut header = [0; 6];
    read(file, base, &mut header)?;
    let count = word(&header, 2);
    let strings = word(&header, 4);
    if word(&header, 0) > 1 || 6 + count * 12 > strings || strings as u64 > extent {
        return Err(ERROR_FILE_INVALID);
    }
    let mut names = vec![0; count * 12];
    read(file, base + 6, &mut names)?;
    let entry = names
        .chunks_exact(12)
        .filter(|r| word(r, 6) == 5)
        .filter_map(|r| match (word(r, 0), word(r, 2)) {
            // Windows symbol, BMP and full Unicode, then Unicode platform.
            (3, 0 | 1 | 10) => Some((0, r)),
            (0, 0..=6) => Some((1, r)),
            _ => None,
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, record)| record)
        .ok_or(ERROR_FILE_INVALID)?;
    let size = word(entry, 8);
    let offset = strings + word(entry, 10);
    if size == 0 || !size.is_multiple_of(2) || (offset + size) as u64 > extent {
        return Err(ERROR_FILE_INVALID);
    }
    let mut bytes = vec![0; size];
    read(file, base + offset as u64, &mut bytes)?;
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|p| u16::from_be_bytes([p[0], p[1]]))
        .collect();
    let text = String::from_utf16(&units).map_err(|_| ERROR_FILE_INVALID)?;
    Ok(FileVersion {
        numbers: numbers(text.trim_end_matches('\0')).ok_or(ERROR_FILE_INVALID)?,
        // The language of a name record describes its text. MSI font
        // versions have no PE translation table.
        languages: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::Root;
    use super::*;
    use std::fs;

    fn sample(tag: [u8; 4], text: &str) -> Vec<u8> {
        let version: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let mut data = vec![0; 28];
        data[..4].copy_from_slice(&tag);
        data[4..6].copy_from_slice(&1u16.to_be_bytes());
        data[12..16].copy_from_slice(b"name");
        data[20..24].copy_from_slice(&28u32.to_be_bytes());
        data[24..28].copy_from_slice(&(18 + version.len() as u32).to_be_bytes());
        for field in [0u16, 1, 18, 3, 1, 1033, 5, version.len() as u16, 0] {
            data.extend(field.to_be_bytes());
        }
        data.extend(version);
        data
    }

    #[test]
    fn sfnt_name_version_uses_big_endian_fields_and_rejects_invalid_ranges() {
        let root = Root::new();
        let path = root.0.join("test.font");
        let query = |data: &[u8]| {
            fs::write(&path, data).unwrap();
            file_version(&File::open(&path).unwrap())
        };
        for tag in [*b"OTTO", [0, 1, 0, 0]] {
            let data = sample(tag, "Version 4.032; edition");
            assert_eq!(query(&data), Ok(("4.32.0.0".into(), String::new())));
            for offset in [4, 20, 24, 28, 30, 32, 34, 36, 40, 42, 44] {
                let mut broken = data.clone();
                broken[offset..offset + 2].copy_from_slice(&u16::MAX.to_be_bytes());
                assert_eq!(query(&broken), Err(ERROR_FILE_INVALID), "field {offset}");
            }
            assert_eq!(query(&data[..data.len() - 1]), Err(ERROR_FILE_INVALID));
        }
        assert_eq!(numbers("Version 1.009 beta"), Some([1, 9, 0, 0]));
        assert_eq!(numbers("no version"), None);
        assert_eq!(numbers("Version 1.65536"), None);
        assert_eq!(numbers("Version 1.2.3"), None);
        assert_eq!(
            query(&sample(*b"RAW!", "Version 4.02")),
            Err(ERROR_FILE_INVALID)
        );
    }
}
