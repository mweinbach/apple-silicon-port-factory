//! PE/COFF bound import directory. Each descriptor is followed by its
//! IMAGE_BOUND_FORWARDER_REF records. All module names are relative to
//! the first descriptor. Use only verified, unoccupied header padding.

use super::{dword, set_dword, Layout, Result, BAD_IMAGE, BOUND_IMPORT};
use crate::types::err;

pub(super) struct Binding<'a> {
    pub(super) name: &'a str,
    pub(super) stamp: u32,
    pub(super) forwarders: Vec<(String, u32)>,
}

fn encode(records: &[Binding<'_>]) -> Result<Vec<u8>> {
    let mut used = 8; // an all-zero sentinel before the strings
    let mut names = 0;
    for item in records {
        used += 8 + item.forwarders.len() * 8;
        names += item.name.len() + 1;
        names += item
            .forwarders
            .iter()
            .map(|(name, _)| name.len() + 1)
            .sum::<usize>();
        if used + names > u16::MAX as usize {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
    }
    let mut bytes = vec![0; (used + names + 3) & !3];
    let mut cursor = 0;
    let mut write = |name: &str, stamp: u32, count: usize| -> Result<()> {
        set_dword(&mut bytes, cursor, stamp)?;
        set_dword(&mut bytes, cursor + 4, used as u32 | (count as u32) << 16)?;
        bytes[used..used + name.len()].copy_from_slice(name.as_bytes());
        cursor += 8;
        used += name.len() + 1;
        Ok(())
    };
    for item in records {
        write(item.name, item.stamp, item.forwarders.len())?;
        for (name, stamp) in &item.forwarders {
            write(name, *stamp, 0)?;
        }
    }
    Ok(bytes)
}

pub(super) fn install(
    layout: &Layout,
    bytes: &mut [u8],
    records: &[Binding<'_>],
) -> Result<Vec<u8>> {
    let entry = layout.field(BOUND_IMPORT)?;
    let data = encode(records)?;
    let start = layout.table.end;
    let end = start + data.len();
    if end > layout.headers || bytes[start..end].iter().any(|&b| b != 0) {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    check_header_span(layout, bytes, start, end)?;
    bytes[start..end].copy_from_slice(&data);
    set_dword(bytes, entry, start as u32)?;
    set_dword(bytes, entry + 4, data.len() as u32)?;
    Ok(data)
}

fn check_header_span(layout: &Layout, bytes: &[u8], start: usize, end: usize) -> Result<()> {
    for index in 0.. {
        if layout.field(index).is_err() {
            break;
        }
        if index == BOUND_IMPORT {
            continue;
        }
        let (rva, len) = layout.directory(bytes, index)?;
        if (rva as usize) < end && rva as usize + len as usize > start {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
    }
    Ok(())
}

// Reclaim only records which match the exact layout we write. Validate all
// relative strings, forwarder counts, reserved fields and padding before
// clearing any bytes, including when changing the binding format.
pub(super) fn clear_prior(layout: &Layout, bytes: &mut [u8], expected: &[&str]) -> Result<()> {
    let (rva, len) = layout.directory(bytes, BOUND_IMPORT)?;
    let start = rva as usize;
    let end = start + len as usize;
    if start != layout.table.end || len as usize > u16::MAX as usize || end > layout.headers {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    check_header_span(layout, bytes, start, end)?;
    let data = &bytes[start..end];
    let mut at = 0;
    let mut read = || -> Result<(&str, u32, usize)> {
        let stamp = dword(data, at)?;
        let field = dword(data, at + 4)?;
        let offset = field as u16 as usize;
        let count = (field >> 16) as usize;
        at += 8;
        if stamp == 0 || stamp == u32::MAX || offset == 0 {
            return Err(BAD_IMAGE);
        }
        let text = data.get(offset..).ok_or(BAD_IMAGE)?;
        let length = text
            .iter()
            .take(260)
            .position(|b| *b == 0)
            .filter(|n| *n > 0)
            .ok_or(BAD_IMAGE)?;
        let name = std::str::from_utf8(&text[..length]).map_err(|_| BAD_IMAGE)?;
        Ok((name, stamp, count))
    };
    let mut old = Vec::with_capacity(expected.len());
    for &expected_name in expected {
        let (name, stamp, count) = read()?;
        if name != expected_name || count > super::MAX_MODULES {
            return Err(BAD_IMAGE);
        }
        let mut forwarders = Vec::new();
        for _ in 0..count {
            let (name, stamp, reserved) = read()?;
            if reserved != 0 || name.contains(['/', '\\', ':', ';']) {
                return Err(BAD_IMAGE);
            }
            forwarders.push((name.to_owned(), stamp));
        }
        old.push(Binding {
            name,
            stamp,
            forwarders,
        });
    }
    if data != encode(&old)? {
        return Err(BAD_IMAGE);
    }
    bytes[start..end].fill(0);
    let entry = layout.field(BOUND_IMPORT)?;
    set_dword(bytes, entry, 0)?;
    set_dword(bytes, entry + 4, 0)
}
