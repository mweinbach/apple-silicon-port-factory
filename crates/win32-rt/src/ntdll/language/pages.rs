//! Serialize the guest NLS provider's code page and reversible case tables
//! in the layouts described by Wine 12.0-rc2 dlls/ntdll/locale_private.h,
//! include/winternl.h and tools/make_unicode. No external tables embedded.
//! Copyright Alexandre Julliard and the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::{STATUS_OBJECT_NAME_NOT_FOUND, STATUS_UNSUCCESSFUL};
use crate::kernel32::string;
use crate::strings::{wlower, wupper};
use crate::types::*;
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

pub(super) fn add_words(bytes: &mut Vec<u8>, words: &[u16]) {
    bytes.extend(words.iter().flat_map(|v| v.to_le_bytes()));
}

// These are the same supplementary one-WCHAR pairs used by
// ntdll/custom_cp.rs. NLS maps only a reversible pair, not a full Unicode
// expansion such as converting sharp s to multiple characters.
fn reversible_upper(unit: u16) -> u16 {
    match unit {
        0x1f80..=0x1f87 | 0x1f90..=0x1f97 | 0x1fa0..=0x1fa7 => unit + 8,
        0x1fb3 | 0x1fc3 | 0x1ff3 => unit + 9,
        0x0277 => 0xa7dd,
        0x027c => 0xa7e2,
        0xab4b | 0xab4c => unit + 0x21,
        _ => {
            let upper = wupper(unit);
            if upper == unit || wlower(upper) == unit {
                upper
            } else {
                unit
            }
        }
    }
}

pub(super) fn compress_case(mapping: &[u16]) -> Vec<u16> {
    // Store 256 offsets followed by interned 16-entry offset and delta
    // blocks. Indexing the resulting table consumes 8, then 4, then 4 bits.
    fn intern(data: &mut Vec<u16>, known: &mut HashMap<[u16; 16], u16>, row: [u16; 16]) -> u16 {
        *known.entry(row).or_insert_with(|| {
            let index = data.len() as u16;
            data.extend(row);
            index
        })
    }
    let mut data = vec![0; 256];
    let mut known = HashMap::new();
    for high in 0..256 {
        let mut row = [0u16; 16];
        for (middle, offset) in row.iter_mut().enumerate() {
            let base = (high << 8) | (middle << 4);
            let deltas =
                std::array::from_fn(|low| mapping[base + low].wrapping_sub((base + low) as u16));
            *offset = intern(&mut data, &mut known, deltas);
        }
        data[high] = intern(&mut data, &mut known, row);
    }
    data
}

pub(super) fn case_map() -> &'static [u8] {
    static MAP: OnceLock<Vec<u8>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut lower: Vec<_> = (0..=u16::MAX).collect();
        let upper: Vec<_> = (0..=u16::MAX)
            .map(|unit| {
                let result = reversible_upper(unit);
                if result != unit {
                    lower[usize::from(result)] = unit;
                }
                result
            })
            .collect();
        let mut data = 1u16.to_le_bytes().to_vec();
        for table in [upper, lower] {
            let entries = compress_case(&table);
            add_words(&mut data, &[(entries.len() + 1) as u16]);
            add_words(&mut data, &entries);
        }
        data
    })
}

fn decode(cp: u32, bytes: &[u8], replacement: u16) -> u16 {
    string::decode_cp_to_utf16_strict(cp, bytes, false)
        .ok()
        .and_then(|decoded| decoded.first().copied())
        .unwrap_or(replacement)
}

pub(super) unsafe fn code_page(cp: u32) -> Result<Vec<u8>, NTSTATUS> {
    // Resolve installed numeric IDs only. ACP/OEMCP aliases and the UTF-8
    // pseudo-header used by RtlInitCodePageTable are not loadable files.
    if !(4..=65535).contains(&cp) || string::IsValidCodePage(cp) == FALSE {
        return Err(STATUS_OBJECT_NAME_NOT_FOUND);
    }
    let mut info = [0u8; 544];
    if string::GetCPInfoExW(cp, 0, info.as_mut_ptr()) == FALSE {
        return Err(STATUS_OBJECT_NAME_NOT_FOUND);
    }
    let max_bytes = u32::from_le_bytes(info[..4].try_into().unwrap());
    let default = info[4];
    let replacement = u16::from_le_bytes([info[18], info[19]]);
    let ranges = info[6..18]
        .chunks_exact(2)
        .take_while(|r| r[0] != 0)
        .count();
    if !matches!((max_bytes, ranges), (1, 0) | (2, 1..=6)) {
        return Err(STATUS_OBJECT_NAME_NOT_FOUND);
    }
    let mut lead = [false; 256];
    for range in info[6..6 + ranges * 2].chunks_exact(2) {
        for byte in range[0]..=range[1] {
            lead[usize::from(byte)] = true;
        }
    }

    // Build the reverse map with the same best-fit data used by
    // WideCharToMultiByte. The counted API visits each WCHAR independently.
    let unicode: Vec<_> = (0..=u16::MAX).collect();
    let mut encoded = vec![0; unicode.len() * max_bytes as usize];
    let length = string::WideCharToMultiByte(
        cp,
        0,
        unicode.as_ptr(),
        unicode.len() as i32,
        encoded.as_mut_ptr(),
        encoded.len() as i32,
        null(),
        null_mut(),
    );
    if length == 0 {
        return Err(STATUS_OBJECT_NAME_NOT_FOUND);
    }
    let mut stream = encoded[..length as usize].iter().copied();
    let mut wide = Vec::with_capacity(unicode.len());
    for _ in 0..unicode.len() {
        let first = stream.next().ok_or(STATUS_UNSUCCESSFUL)?;
        wide.push(if lead[usize::from(first)] {
            u16::from_be_bytes([first, stream.next().ok_or(STATUS_UNSUCCESSFUL)?])
        } else {
            u16::from(first)
        });
    }
    if stream.next().is_some() {
        return Err(STATUS_UNSUCCESSFUL);
    }

    let mut table = vec![
        13,
        cp as u16,
        max_bytes as u16,
        u16::from(default),
        replacement,
        decode(cp, &[default], replacement),
        wide[usize::from(replacement)],
    ];
    table.extend(
        info[6..18]
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]])),
    );
    table.push(0); // offset to the wide table, fixed up below
    let start = table.len();
    for byte in 0..=u8::MAX {
        table.push(if lead[byte as usize] {
            0
        } else {
            decode(cp, &[byte], replacement)
        });
    }
    table.push(0); // no separate OEM display-glyph override table
    table.push(ranges as u16);
    if ranges != 0 {
        let index = table.len();
        table.resize(index + 256, 0);
        for first in 0..=u8::MAX {
            if !lead[usize::from(first)] {
                continue;
            }
            table[index + usize::from(first)] = (table.len() - index) as u16;
            for second in 0..=u8::MAX {
                table.push(decode(cp, &[first, second], replacement));
            }
        }
    }
    table.push(if ranges == 0 { 0 } else { 4 });
    table[13] = u16::try_from(table.len() - start).map_err(|_| STATUS_UNSUCCESSFUL)?;
    let mut data = Vec::with_capacity(table.len() * 2 + encoded.len());
    add_words(&mut data, &table);
    if ranges == 0 {
        data.extend(wide.into_iter().map(|v| v as u8));
    } else {
        add_words(&mut data, &wide);
    }
    Ok(data)
}
