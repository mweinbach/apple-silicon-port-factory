//! Binary character data for the guest locale file. Layout and the
//! one-unit mapping exceptions follow Wine 12.0-rc2 tools/make_unicode
//! and dlls/kernelbase/locale.c. Classification, normalization and
//! transliteration come from the runtime's existing Win32 NLS provider.
//! Copyright (C) Alexandre Julliard and the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::STATUS_UNSUCCESSFUL;
use super::pages::{add_words, compress_case};
use crate::kernel32::string;
use crate::types::{FALSE, NTSTATUS};
use std::collections::HashMap;

fn short(n: usize) -> Result<u16, NTSTATUS> {
    u16::try_from(n).map_err(|_| STATUS_UNSUCCESSFUL)
}

// The first two levels use byte offsets, not WORD offsets as in the
// casemap. The last level consists of byte indices into a C1/C2/C3 array.
pub(super) unsafe fn types(data: &mut Vec<u8>) -> Result<(), NTSTATUS> {
    let units: Vec<_> = (0..=u16::MAX).collect();
    let mut classes = [vec![0; 65536], vec![0; 65536], vec![0; 65536]];
    for (i, values) in classes.iter_mut().enumerate() {
        if string::GetStringTypeW(1 << i, units.as_ptr(), 65536, values.as_mut_ptr()) == FALSE {
            return Err(STATUS_UNSUCCESSFUL);
        }
    }
    let mut types = Vec::new();
    let mut known = HashMap::new();
    let mut indices = Vec::with_capacity(65536);
    for ch in 0..65536 {
        let triple = [classes[0][ch], classes[1][ch], classes[2][ch]];
        let index = known.entry(triple).or_insert_with(|| {
            let index = types.len() / 6;
            add_words(&mut types, &triple);
            index
        });
        indices.push(u8::try_from(*index).map_err(|_| STATUS_UNSUCCESSFUL)?);
    }
    let mut bytes = vec![0; 512];
    let mut blocks = HashMap::new();
    let mut rows = HashMap::new();
    for (i, page) in indices.chunks_exact(256).enumerate() {
        let mut row = [0u16; 16];
        for (slot, chunk) in row.iter_mut().zip(page.chunks_exact(16)) {
            let at = blocks.entry(chunk).or_insert_with(|| {
                let at = bytes.len();
                bytes.extend_from_slice(chunk);
                at
            });
            *slot = short(*at)?;
        }
        let at = rows.entry(row).or_insert_with(|| {
            let at = bytes.len();
            add_words(&mut bytes, &row);
            at
        });
        bytes[i * 2..i * 2 + 2].copy_from_slice(&short(*at)?.to_le_bytes());
    }
    add_words(
        data,
        &[
            short(4 + types.len() + bytes.len())?,
            short(2 + types.len())?,
        ],
    );
    data.extend(types);
    data.extend(bytes);
    data.resize(data.len().next_multiple_of(8), 0);
    Ok(())
}

fn emit(data: &mut Vec<u8>, mapped: &[u16]) -> Result<(), NTSTATUS> {
    let words = compress_case(mapped);
    add_words(data, &[short(words.len() + 1)?]);
    add_words(data, &words);
    Ok(())
}

// Separate characters to prevent context-sensitive mappings from changing
// adjacent results. The compressed file supports only 1:1 BMP entries.
// NormalizeString (used by FoldStringW(MAP_FOLDCZONE)) rejects embedded NULs,
// so pick a control separator outside `range` that passes through unchanged.
unsafe fn project(
    mapped: &mut [u16],
    flags: u32,
    range: std::ops::RangeInclusive<u16>,
) -> Result<(), NTSTATUS> {
    let separator = if range.contains(&0x000a) {
        0u16
    } else {
        0x000a
    };
    let mut src = Vec::new();
    for ch in range.clone() {
        src.extend([ch, separator]);
    }
    let mut dst = vec![0; src.len() * 4];
    let count = if flags < 0x100 {
        string::FoldStringW(
            flags,
            src.as_ptr(),
            src.len() as i32,
            dst.as_mut_ptr(),
            dst.len() as i32,
        )
    } else {
        string::LCMapStringW(
            0x409,
            flags,
            src.as_ptr(),
            src.len() as i32,
            dst.as_mut_ptr(),
            dst.len() as i32,
        )
    };
    if count == 0 {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let mut output = dst[..count as usize].split(|&w| w == separator);
    for ch in range {
        if let [value] = output.next().ok_or(STATUS_UNSUCCESSFUL)? {
            mapped[usize::from(ch)] = *value;
        }
    }
    if !matches!(output.next(), Some([])) || output.next().is_some() {
        return Err(STATUS_UNSUCCESSFUL);
    }
    Ok(())
}

pub(super) unsafe fn append(data: &mut Vec<u8>) -> Result<(), NTSTATUS> {
    let identity: Vec<_> = (0..=u16::MAX).collect();
    let mut digits = identity.clone();
    project(&mut digits, 0x80, 1..=0xd7ff)?;
    project(&mut digits, 0x80, 0xe000..=0xffff)?;
    emit(data, &digits)?;

    let mut compat = identity.clone();
    project(&mut compat, 0x10, 0xf900..=0xfaff)?;
    emit(data, &compat)?;

    let mut hira = identity.clone();
    let mut kata = identity.clone();
    for ch in (0x3041u16..=0x3096).chain(0x309d..=0x309e) {
        hira[usize::from(ch + 0x60)] = ch;
        kata[usize::from(ch)] = ch + 0x60;
    }
    emit(data, &hira)?;
    emit(data, &kata)?;

    let mut half = identity.clone();
    let mut full = identity.clone();
    for range in [
        0x20..=0x7e,
        0x2000..=0x26ff,
        0x3000..=0x31ff,
        0xff01..=0xffef,
    ] {
        project(&mut half, 0x0040_0000, range.clone())?;
        project(&mut full, 0x0080_0000, range)?;
    }
    for (ch, value) in [
        (0x2018, 0x27),
        (0x2019, 0x27),
        (0x201c, 0x22),
        (0x201d, 0x22),
        (0x309b, 0xff9e),
        (0x309c, 0xff9f),
    ] {
        half[ch] = value;
    }
    full[0x309b] = 0x3099;
    full[0x309c] = 0x309a;
    emit(data, &half)?;
    emit(data, &full)?;

    for flags in [0x0400_0000, 0x0200_0000] {
        let mut mapped = identity.clone();
        project(&mut mapped, flags, 0x3400..=0x4dbf)?;
        project(&mut mapped, flags, 0x4e00..=0x9fff)?;
        project(&mut mapped, flags, 0xf900..=0xfaff)?;
        emit(data, &mapped)?;
    }
    Ok(())
}
