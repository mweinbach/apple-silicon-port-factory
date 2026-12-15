//! Build a guest locale.nls from this runtime's existing NLS providers.
//! The byte and WORD offsets follow Wine 12.0-rc2 include/winternl.h,
//! tools/make_unicode and dlls/kernelbase/locale.c. Only supported locale,
//! Gregorian calendar and geography records are advertised.
//! Copyright (C) Alexandre Julliard and the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::STATUS_UNSUCCESSFUL;
use super::{charmaps, pages::add_words};
use crate::kernel32::string::{self, ResolvedLocale};
use crate::types::NTSTATUS;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::OnceLock;

const NO_OVERRIDES: u32 = 0x8000_0000;
const GENITIVE: u32 = 0x1000_0000;
const RECORD: usize = 0x148;
const CALENDAR: usize = 0x48;
const HEADER: usize = 0x4c;

fn word(data: &mut [u8], offset: usize, n: u16) {
    data[offset..offset + 2].copy_from_slice(&n.to_le_bytes());
}

fn dword(data: &mut [u8], offset: usize, n: u32) {
    data[offset..offset + 4].copy_from_slice(&n.to_le_bytes());
}

fn next(data: &mut [u8], field: usize) {
    dword(data, field, data.len() as u32);
}

// All string offsets in the NLS locale records are in WCHARs. A counted
// string ends with an extra NUL. Arrays contain DWORD offsets to strings.
struct Pool {
    words: Vec<u16>,
    indices: HashMap<Vec<u16>, u32>,
}

impl Pool {
    fn new() -> Self {
        Self {
            words: vec![0, 0],
            indices: HashMap::new(),
        }
    }

    fn add(&mut self, words: Vec<u16>) -> u32 {
        if let Some(index) = self.indices.get(&words) {
            return *index;
        }
        let index = self.words.len() as u32;
        self.words.extend_from_slice(&words);
        self.indices.insert(words, index);
        index
    }

    fn binary(&mut self, contents: &[u16]) -> u32 {
        if contents.is_empty() {
            return 0;
        }
        let mut words = vec![contents.len() as u16];
        words.extend_from_slice(contents);
        words.push(0);
        self.add(words)
    }

    fn text(&mut self, s: &str) -> u32 {
        self.binary(&s.encode_utf16().collect::<Vec<_>>())
    }

    fn strings(&mut self, strings: &[String]) -> u32 {
        if strings.is_empty() {
            return 0;
        }
        let mut words = vec![strings.len() as u16];
        for s in strings {
            let offset = self.text(s);
            words.extend([offset as u16, (offset >> 16) as u16]);
        }
        self.add(words)
    }
}

fn field(locale: &ResolvedLocale, ty: u32) -> Option<String> {
    string::locale_info_for(locale, ty | NO_OVERRIDES)
}

unsafe fn calendar_text(id: u32, ty: u32) -> Option<String> {
    let mut buffer = [0u16; 128];
    let n = string::GetCalendarInfoW(id, 1, ty, buffer.as_mut_ptr(), 128, std::ptr::null_mut());
    (n > 0).then(|| String::from_utf16_lossy(&buffer[..n as usize - 1]))
}

unsafe fn record(
    pool: &mut Pool,
    locale: &ResolvedLocale,
    mut entry: [u8; RECORD],
    geoids: &mut BTreeSet<i32>,
) -> [u8; RECORD] {
    dword(&mut entry, 0, pool.text(&locale.bcp47));
    // Numbered locales use their LANGID as the string-resource key.
    // Win11 KernelBase 49708 supplies these default calendar selectors
    // when there are no locale-specific Hijri or Persian variants.
    word(&mut entry, 0x0a, locale.lcid as u16);
    entry[0x7a] = 6;
    entry[0x7b] = 22;
    for (offset, ty) in [
        (0x04, 0x7a),
        (0x2c, 0x0c),
        (0x30, 0x0e),
        (0x34, 0x0f),
        (0x38, 0x14),
        (0x3c, 0x16),
        (0x40, 0x17),
        (0x44, 0x50),
        (0x48, 0x51),
        (0x4c, 0x28),
        (0x50, 0x29),
        (0x80, 0x03),
        (0x84, 0x59),
        (0x88, 0x1001),
        (0x8c, 0x04),
        (0x90, 0x1002),
        (0x94, 0x08),
        (0x98, 0x07),
        (0x9c, 0x5a),
        (0xa0, 0x15),
        (0xa4, 0x1007),
        (0xa8, 0x1008),
        (0xb0, 0x67),
        (0xb4, 0x68),
        (0xb8, 0x6d),
        (0xec, 0x72),
        (0xf0, 0x73),
        (0xf4, 0x76),
        (0xf8, 0x69),
        (0xfc, 0x6a),
        (0x100, 0x6b),
        (0x114, 0x6e),
        (0x124, 0x7b),
        (0x128, 0x5e),
        (0x12c, 0x6c),
        (0x130, 0x7c),
        (0x138, 0x7e),
        (0x13c, 0x7f),
    ] {
        if let Some(text) = field(locale, ty) {
            dword(&mut entry, offset, pool.text(&text));
        }
    }
    for (offset, ty) in [(0x78, 0x100a), (0xdc, 0x74), (0xde, 0x75)] {
        if let Some(value) = field(locale, ty).and_then(|s| s.parse().ok()) {
            word(&mut entry, offset, value);
        }
    }
    if let Some(value) = field(locale, 0x5b).and_then(|s| s.parse::<u32>().ok()) {
        if value != 0 {
            geoids.insert(value as i32);
        }
        word(&mut entry, 0x76, value as u16);
        dword(&mut entry, 0x134, value);
    }
    for (offset, ty) in [(0x24, 0x10), (0x28, 0x18)] {
        if let Some(groups) = field(locale, ty) {
            let words: Vec<_> = groups
                .split(';')
                .filter_map(|n| n.parse::<u16>().ok())
                .take_while(|&n| n != 0)
                .collect();
            dword(&mut entry, offset, pool.binary(&words));
        }
    }
    if let Some(digits) = field(locale, 0x13) {
        let strings: Vec<_> = digits.chars().map(|c| c.to_string()).collect();
        dword(&mut entry, 0x54, pool.strings(&strings));
    }
    // The first format is the locale default. No invented alternates.
    for (offset, ty) in [
        (0x58, 0x1003),
        (0x5c, 0x1f),
        (0x60, 0x20),
        (0x64, 0x1006),
        (0x68, 0x5d),
        (0x118, 0x79),
        (0x140, 0x78),
    ] {
        if let Some(format) = field(locale, ty) {
            dword(&mut entry, offset, pool.strings(&[format]));
        }
    }
    for (offset, first, count) in [
        (0xbc, 0x2a, 7),
        (0xc0, 0x31, 7),
        (0x11c, 0x60, 7),
        (0xc4, 0x38, 12),
        (0xc8, 0x44, 12),
        (0xcc, GENITIVE | 0x38, 12),
        (0xd0, GENITIVE | 0x44, 12),
    ] {
        let mut names: Vec<_> = (first..first + count)
            .map(|ty| field(locale, ty).unwrap_or_default())
            .collect();
        if names.iter().all(String::is_empty) {
            continue;
        }
        if count == 12 {
            names.push(String::new());
        }
        dword(&mut entry, offset, pool.strings(&names));
    }
    if let Some(name) = calendar_text(locale.lcid, 2) {
        dword(&mut entry, 0x7c, pool.binary(&[1]));
        dword(&mut entry, 0xd4, pool.strings(&[name]));
    }
    for (offset, ty) in [(0x108, 4), (0x10c, 0x39)] {
        if let Some(era) = calendar_text(locale.lcid, ty) {
            dword(&mut entry, offset, pool.text(&era));
        }
    }
    entry
}

unsafe fn calendar(pool: &mut Pool, locale: &[u8; RECORD]) -> [u8; CALENDAR] {
    // Calendar 1 uses the locale-specific data above. The common record
    // uses the invariant formats and the supported two-digit-year setting.
    let mut data = [0u8; CALENDAR];
    word(&mut data, 0, 1);
    if let Some(max_year) =
        calendar_text(string::LOCALE_INVARIANT, 0x30).and_then(|s| s.parse().ok())
    {
        word(&mut data, 2, max_year);
    }
    for (dst, src) in [
        (4, 0x5c),
        (8, 0x64),
        (0xc, 0x60),
        (0x18, 0xbc),
        (0x1c, 0xc0),
        (0x20, 0xc4),
        (0x24, 0xc8),
        (0x2c, 0x140),
        (0x34, 0x11c),
        (0x38, 0x130),
    ] {
        data[dst..dst + 4].copy_from_slice(&locale[src..src + 4]);
    }
    if let Some(name) = calendar_text(string::LOCALE_INVARIANT, 2) {
        dword(&mut data, 0x28, pool.text(&name));
    }
    for (offset, ty) in [(0x10, 4), (0x30, 0x39)] {
        if let Some(era) = calendar_text(string::LOCALE_INVARIANT, ty) {
            dword(&mut data, offset, pool.strings(&[era]));
        }
    }
    data
}

unsafe fn add_locales(data: &mut Vec<u8>, geoids: &mut BTreeSet<i32>) -> Result<(), NTSTATUS> {
    let mut ids: BTreeSet<_> = string::language_group_lcids()
        .chain([string::LOCALE_INVARIANT])
        .collect();
    let mut records = BTreeMap::new();
    let mut names = BTreeMap::new();
    let mut pool = Pool::new();
    while let Some(id) = ids.pop_first() {
        if records.contains_key(&id) || matches!(id, 0 | 0x400 | 0x800 | 0xc00 | 0x1000 | 0x1400) {
            continue;
        }
        let Some(locale) = string::resolve_lcid(id) else {
            continue;
        };
        if id != locale.lcid {
            continue;
        }
        // Wine's compare_locale_names folds ASCII case and treats '_' as '-'.
        let key = locale.bcp47.to_ascii_uppercase().replace('_', "-");
        if names.contains_key(&key) {
            continue;
        }
        let Some(numeric) = string::internal::numeric_record(id) else {
            continue;
        };
        // Index names first. Both name and LCID indices use WORD offsets.
        let name = u16::try_from(pool.text(&locale.bcp47)).map_err(|_| STATUS_UNSUCCESSFUL)?;
        if let Some(parent) = field(&locale, 0x6d).and_then(|s| string::resolve_locale_tag(&s)) {
            if !records.contains_key(&parent.lcid) {
                ids.insert(parent.lcid);
            }
        }
        records.insert(id, (locale, numeric, name));
        names.insert(key, id);
    }
    if !records.contains_key(&string::LOCALE_INVARIANT) || !records.contains_key(&0x409) {
        return Err(STATUS_UNSUCCESSFUL);
    }
    let count = u16::try_from(records.len()).map_err(|_| STATUS_UNSUCCESSFUL)?;
    let mut table = vec![0; HEADER];
    dword(&mut table, 0, 8);
    dword(&mut table, 8, 7);
    dword(&mut table, 12, 0x5344_534e);
    word(&mut table, 0x1e, count);
    word(&mut table, 0x20, count);
    word(&mut table, 0x22, RECORD as u16);
    word(&mut table, 0x28, count);
    word(&mut table, 0x38, 1);
    word(&mut table, 0x3a, CALENDAR as u16);
    next(&mut table, 0x2c);
    let mut rows = BTreeMap::new();
    for (i, (&id, (_, _, name))) in records.iter().enumerate() {
        table.extend(id.to_le_bytes());
        add_words(&mut table, &[i as u16, *name]);
        rows.insert(id, (i as u16, *name));
    }
    next(&mut table, 0x30);
    for &id in names.values() {
        let (index, name) = rows[&id];
        add_words(&mut table, &[name, index]);
        table.extend(id.to_le_bytes());
    }
    next(&mut table, 0x24);
    let mut common = None;
    for (id, (locale, numeric, _)) in records {
        let row = record(&mut pool, &locale, numeric, geoids);
        if id == string::LOCALE_INVARIANT {
            common = Some(calendar(&mut pool, &row));
        }
        table.extend(row);
    }
    next(&mut table, 0x3c);
    table.extend(common.ok_or(STATUS_UNSUCCESSFUL)?);
    next(&mut table, 0x40);
    add_words(&mut table, &pool.words);
    data.extend(table);
    data.resize(data.len().next_multiple_of(4), 0);
    Ok(())
}

unsafe fn geo(id: i32, ty: u32) -> String {
    let mut text = [0u16; 64];
    let count = string::GetGeoInfoW(id, ty, text.as_mut_ptr(), 64, 0);
    String::from_utf16_lossy(&text[..(count as usize).saturating_sub(1)])
}

fn fixed(dst: &mut [u8], s: &str) {
    for (chunk, unit) in dst.chunks_exact_mut(2).zip(s.encode_utf16()) {
        chunk.copy_from_slice(&unit.to_le_bytes());
    }
}

unsafe fn add_geoids(data: &mut Vec<u8>, mut ids: BTreeSet<i32>) {
    let mut entries = BTreeMap::new();
    while let Some(id) = ids.pop_first() {
        if entries.contains_key(&id) {
            continue;
        }
        let name = geo(id, 17);
        if name.is_empty() {
            continue;
        }
        let parent = geo(id, 13).parse::<u32>().unwrap_or_default();
        let class = if geo(id, 1).is_empty() { 14 } else { 16 };
        let mut entry = [0u8; 104];
        dword(&mut entry, 0, id as u32);
        dword(&mut entry, 52, class);
        dword(&mut entry, 56, parent);
        for (offset, end, ty) in [
            (4, 28, 2),
            (28, 52, 3),
            (60, 68, 4),
            (68, 76, 5),
            (80, 88, 15),
            (88, 104, 16),
        ] {
            fixed(&mut entry[offset..end], &geo(id, ty));
        }
        for (offset, ty) in [(76, 12), (78, 14)] {
            if let Ok(n) = geo(id, ty).parse() {
                word(&mut entry, offset, n);
            }
        }
        entries.insert(id, (name, entry));
        if parent != 0 && !entries.contains_key(&(parent as i32)) {
            ids.insert(parent as i32);
        }
    }
    let mut table = vec![0; 28];
    fixed(&mut table[..8], "geo");
    dword(&mut table, 12, 28);
    dword(&mut table, 16, entries.len() as u32);
    let mut names = BTreeMap::new();
    for (i, (_, (name, entry))) in entries.into_iter().enumerate() {
        if name == "001" {
            names.insert("XX".to_string(), i as u32);
        }
        names.insert(name, i as u32);
        table.extend(entry);
    }
    next(&mut table, 20);
    dword(&mut table, 24, names.len() as u32);
    for (name, i) in names {
        let mut text = [0u8; 8];
        fixed(&mut text, &name);
        table.extend(text);
        table.extend(i.to_le_bytes());
    }
    next(&mut table, 8);
    data.extend(table);
}

unsafe fn build() -> Result<Vec<u8>, NTSTATUS> {
    let mut data = vec![0; 32];
    let mut geoids = BTreeSet::new();
    next(&mut data, 0);
    charmaps::types(&mut data)?;
    next(&mut data, 16);
    add_locales(&mut data, &mut geoids)?;
    next(&mut data, 20);
    charmaps::append(&mut data)?;
    next(&mut data, 24);
    add_geoids(&mut data, geoids);
    next(&mut data, 28);
    Ok(data)
}

pub(super) unsafe fn data() -> Result<&'static [u8], NTSTATUS> {
    static DATA: OnceLock<Result<Vec<u8>, NTSTATUS>> = OnceLock::new();
    DATA.get_or_init(|| build()).as_deref().map_err(|e| *e)
}
