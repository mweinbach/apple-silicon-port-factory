//! Compound storage for Windows Installer databases and transforms.
//! The `ms-cfb` crate handles sectors, allocation chains and directories (MS-CFB).
//! Installer stream names, strings, tables and summary data adapted from
//! Wine 12.0-rc2 dlls/msi/{table.c,string.c,suminfo.c,msipriv.h}.
//! Copyright 2002-2005 Mike McCormack, 2007 Robert Shearman, 2010 Hans
//! Leidekker for CodeWeavers. LGPL-2.1-or-later.

pub(super) mod write;

use super::*;
use crate::kernel32::string;

use std::cell::RefCell;
use std::io::{Cursor, Read};

const TABLE_PREFIX: u16 = 0x4840;
const ALPHABET: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._";
pub(super) const DATABASE: [u8; 16] = guid("000c1084-0000-0000-c000-000000000046").to_bytes();
pub(super) const PATCH: [u8; 16] = guid("000c1086-0000-0000-c000-000000000046").to_bytes();
const SUMMARY: [u8; 16] = guid("f29f85e0-4ff9-1068-ab91-08002b27b3d9").to_bytes();

fn u16_at(data: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        data.get(off..off.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(off..off.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn words(data: &[u8]) -> impl Iterator<Item = u32> + '_ {
    data.chunks_exact(4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn decode_name(name: &str) -> Option<(bool, String)> {
    let table = name.starts_with('\u{4840}');
    let mut units = Vec::new();
    for ch in name.encode_utf16().skip(usize::from(table)) {
        match ch {
            0 => return None,
            ch @ 0x3800..=0x47ff => {
                let pair = (ch - 0x3800) as usize;
                units.push(u16::from(ALPHABET[pair & 63]));
                units.push(u16::from(ALPHABET[pair >> 6]));
            }
            ch @ 0x4800..=0x483f => units.push(u16::from(ALPHABET[(ch - 0x4800) as usize])),
            ch => units.push(ch),
        }
    }
    let name = String::from_utf16(&units).ok()?;
    (!name.is_empty()).then_some((table, name))
}

struct Stream {
    name: String,
    length: usize,
}

/// A validated index of root-level streams. Embedded storages have their own
/// directory trees and cannot shadow a table or signature in the parent.
pub(super) struct Storage<'a> {
    file: RefCell<ms_cfb::CompoundFile<Cursor<&'a [u8]>>>,
    clsid: [u8; 16],
    tables: BTreeMap<String, Stream>,
    streams: BTreeMap<String, Stream>,
}

impl<'a> Storage<'a> {
    pub(super) fn open(bytes: &'a [u8]) -> Option<Self> {
        let stride = match (u16_at(bytes, 26)?, u16_at(bytes, 30)?) {
            (3, 9) => 512,
            (4, 12) => 4096,
            _ => return None,
        };
        if !bytes.len().is_multiple_of(stride) || u32_at(bytes, 44)? as usize > bytes.len() / stride
        {
            return None;
        }
        let file = ms_cfb::CompoundFile::open(Cursor::new(bytes)).ok()?;
        let clsid = file.root_entry().clsid().to_bytes_le();
        let mut tables = BTreeMap::new();
        let mut streams = BTreeMap::new();
        let mut remaining = bytes.len();
        for entry in file.read_root_storage().filter(ms_cfb::Entry::is_stream) {
            let (table, key) = decode_name(entry.name())?;
            let target = if table { &mut tables } else { &mut streams };
            let length = usize::try_from(entry.len()).ok()?;
            remaining = remaining.checked_sub(length)?;
            let value = Stream {
                name: entry.name().to_owned(),
                length,
            };
            if target.insert(key, value).is_some() {
                return None;
            }
        }
        Some(Self {
            file: RefCell::new(file),
            clsid,
            tables,
            streams,
        })
    }

    pub(super) fn clsid(&self) -> [u8; 16] {
        self.clsid
    }

    pub(super) fn tables(&self) -> impl Iterator<Item = &str> {
        self.tables.keys().map(String::as_str)
    }

    pub(super) fn object_size(&self, name: &str) -> Option<usize> {
        self.streams.get(name).map(|entry| entry.length)
    }

    pub(super) fn streams(&self) -> impl Iterator<Item = (&str, usize)> {
        self.streams
            .iter()
            .map(|(name, stream)| (name.as_str(), stream.length))
    }

    pub(super) fn has_stream(&self, name: &str, table: bool) -> bool {
        if table {
            self.tables.contains_key(name)
        } else {
            self.streams.contains_key(name)
        }
    }

    pub(super) fn stream(&self, name: &str, table: bool) -> Option<Vec<u8>> {
        let entry = if table {
            self.tables.get(name)?
        } else {
            self.streams.get(name)?
        };
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(entry.length).ok()?;
        bytes.resize(entry.length, 0);
        self.file
            .borrow_mut()
            .open_stream(&entry.name)
            .ok()?
            .read_exact(&mut bytes)
            .ok()?;
        Some(bytes)
    }
}

pub(super) fn create(clsid: [u8; 16]) -> Option<ms_cfb::CompoundFile<Cursor<Vec<u8>>>> {
    let mut file =
        ms_cfb::CompoundFile::create_with_version(ms_cfb::Version::V3, Cursor::new(Vec::new())).ok()?;
    let Guid { d1, d2, d3, d4 } = Guid::from_bytes(clsid);
    let id = format!("{d1:08x}{d2:04x}{d3:04x}{:016x}", u64::from_be_bytes(d4));
    file.set_storage_clsid("/", id.parse().ok()?).ok()?;
    Some(file)
}

fn decode(bytes: &[u8], codepage: u32) -> Option<String> {
    if codepage == 0 || codepage == crate::strings::ACP {
        return std::str::from_utf8(bytes).ok().map(str::to_owned);
    }
    if codepage == 1200 {
        if !bytes.len().is_multiple_of(2) {
            return None;
        }
        let units = bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect::<Vec<_>>();
        return String::from_utf16(&units).ok();
    }
    if bytes.is_ascii() && (1250..=1258).contains(&codepage) {
        return std::str::from_utf8(bytes).ok().map(str::to_owned);
    }
    if bytes.len() > i32::MAX as usize / 2 - 8 {
        return None;
    }
    let wide = string::decode_cp_to_utf16(codepage, bytes).ok()?;
    String::from_utf16(&wide).ok()
}

pub(super) struct Strings {
    pub(super) width: usize,
    pub(super) codepage: u32,
    entries: Vec<Option<String>>,
}

impl Strings {
    pub(super) fn load(storage: &Storage<'_>) -> Option<Self> {
        let pool = storage.stream("_StringPool", true)?;
        let data = storage.stream("_StringData", true)?;
        Self::from_streams(&pool, &data)
    }

    pub(super) fn from_streams(pool: &[u8], data: &[u8]) -> Option<Self> {
        if !pool.len().is_multiple_of(4) {
            return None;
        }
        let header = u32_at(pool, 0)?;
        let width = if header & 0x8000_0000 != 0 { 3 } else { 2 };
        let codepage = header & 0x7fff_ffff;
        if codepage != 0
            && codepage != crate::strings::ACP
            && string::icu_cp_name(codepage).is_none()
        {
            return None;
        }
        let mut records = words(&pool[4..]);
        let mut entries = vec![None];
        let mut offset = 0usize;
        while let Some(item) = records.next() {
            if entries.len() >= (1 << (8 * width)) {
                return None;
            }
            if item == 0 {
                entries.push(None);
                continue;
            }
            let len = match item & 0xffff {
                0 => records.next()?,
                n => n,
            } as usize;
            let end = offset.checked_add(len)?;
            entries.push(Some(decode(data.get(offset..end)?, codepage)?));
            offset = end;
        }
        (offset == data.len()).then_some(Self {
            width,
            codepage,
            entries,
        })
    }

    pub(super) fn get(&self, id: u32) -> Option<&str> {
        self.entries.get(id as usize)?.as_deref()
    }
}

pub(super) fn column(name: &str, flags: u16) -> Option<MsiColumn> {
    if flags & 0x0100 == 0 || name.is_empty() || name.contains('\0') {
        return None;
    }
    let width = flags & 0x00ff;
    let mut kind = if flags & !0x1000 == 0x0900 {
        'v'
    } else if flags & 0x0200 != 0 {
        'l'
    } else if flags & 0x8000 != 0 {
        'f'
    } else if flags & 0x0800 != 0 {
        if flags & 0x4000 != 0 {
            'g'
        } else {
            's'
        }
    } else {
        if !matches!(width, 2 | 4) {
            return None;
        }
        if flags & 0x4000 != 0 {
            'j'
        } else {
            'i'
        }
    };
    if flags & 0x1000 != 0 {
        kind = kind.to_ascii_uppercase();
    }
    Some(MsiColumn {
        name: name.to_owned(),
        col_type: format!("{kind}{width}"),
        is_key: flags & 0x2000 != 0,
    })
}

pub(super) fn summary(bytes: &[u8]) -> Option<BTreeMap<u32, SummaryProp>> {
    if u16_at(bytes, 0)? != 0xfffe || u32_at(bytes, 24)? != 1 || bytes.get(28..44)? != SUMMARY {
        return None;
    }
    let start = u32_at(bytes, 44)? as usize;
    if start < 48 {
        return None;
    }
    let size = u32_at(bytes, start)? as usize;
    let section = bytes.get(start..start.checked_add(size)?)?;
    let count = u32_at(section, 4)? as usize;
    let begin = 8usize.checked_add(count.checked_mul(8)?)?;
    let records = section.get(8..begin)?;
    let mut positions = BTreeMap::new();
    let mut ids = std::collections::HashSet::new();
    let mut codepage = 0;
    for row in records.chunks_exact(8) {
        let id = u32_at(row, 0)?;
        let off = u32_at(row, 4)? as usize;
        if off < begin || off >= size || !ids.insert(id) || positions.insert(off, id).is_some() {
            return None;
        }
        if id == 1 {
            if u32_at(section, off)? != 2 {
                return None;
            }
            codepage = u32::from(u16_at(section, off + 4)?);
        }
    }
    let mut result = BTreeMap::new();
    let mut end = size;
    for (start, id) in positions.into_iter().rev() {
        let item = section.get(start..end)?;
        end = start;
        let value = match u32_at(item, 0)? {
            2 => SummaryProp::Int(i32::from(u16_at(item, 4)? as i16)),
            3 => SummaryProp::Int(u32_at(item, 4)? as i32),
            30 | 31 => {
                // MS-OLEPS 2.5 counts bytes in a CodePageString, even
                // when the code page is UTF-16. Only VT_LPWSTR counts units.
                let unicode_string = u32_at(item, 0)? == 31;
                let wide = unicode_string || codepage == 1200;
                let unit = if unicode_string { 2 } else { 1 };
                let len = (u32_at(item, 4)? as usize).checked_mul(unit)?;
                let content = item.get(8..8usize.checked_add(len)?)?;
                let text = decode(content, if wide { 1200 } else { codepage })?;
                if len == 0 {
                    SummaryProp::Str(String::new())
                } else {
                    SummaryProp::Str(text.strip_suffix('\0')?.to_owned())
                }
            }
            64 => SummaryProp::FileTime(FILETIME::from_u64(u64::from_le_bytes(
                item.get(4..12)?.try_into().ok()?,
            ))),
            // The Installer summary API does not expose thumbnails or
            // dictionary entries. Continue to the next independent property.
            _ => continue,
        };
        result.insert(id, value);
    }
    Some(result)
}

fn width(column: &MsiColumn, string_width: usize) -> usize {
    match column.col_type.as_bytes()[0].to_ascii_lowercase() {
        b'i' | b'j' => {
            if column.col_type.ends_with('4') {
                4
            } else {
                2
            }
        }
        b'v' => 2,
        _ => string_width,
    }
}

pub(super) fn stream_name(table: &str, columns: &[MsiColumn], row: &[FieldVal]) -> Option<String> {
    let mut stream = table.to_owned();
    for (_, value) in columns.iter().zip(row).filter(|(c, _)| c.is_key) {
        stream.push('.');
        match value {
            FieldVal::Str(s) => stream.push_str(s),
            FieldVal::Int(n) => stream.push_str(&n.to_string()),
            _ => return None,
        }
        if stream.len() > 31 * 4 {
            return None;
        }
    }
    Some(stream)
}

// MSI table streams are column-major. A raw integer of zero is NULL and
// non-null integers have their sign bit biased to preserve the sort order.
fn load_table(
    storage: &Storage<'_>,
    strings: &Strings,
    name: &str,
    columns: Vec<MsiColumn>,
    budget: &mut usize,
) -> Option<MsiTable> {
    let table = MsiTable {
        name: name.to_owned(),
        columns,
        rows: Vec::new(),
        persistent: true,
    };
    if !storage.has_stream(name, true) {
        // Empty MSI tables have schema rows but need no data stream.
        return Some(table);
    }
    let bytes = storage.stream(name, true)?;
    let mut string_width = strings.width;
    let row_size = |n| table.columns.iter().map(|col| width(col, n)).sum::<usize>();
    let mut stride = row_size(string_width);
    if stride == 0 {
        return None;
    }
    if !bytes.len().is_multiple_of(stride)
        && string_width == 3
        && bytes.len().is_multiple_of(row_size(2))
    {
        // A transform can upgrade the pool without rewriting every table.
        string_width = 2;
        stride = row_size(2);
    }
    if !bytes.len().is_multiple_of(stride) {
        return None;
    }
    let count = bytes.len() / stride;
    let per_row = table
        .columns
        .len()
        .checked_mul(std::mem::size_of::<FieldVal>())?
        .checked_add(std::mem::size_of::<Vec<FieldVal>>())?;
    *budget = budget.checked_sub(count.checked_mul(per_row)?)?;
    let mut rows = Vec::new();
    rows.try_reserve_exact(count).ok()?;
    for i in 0..count {
        let mut row = Vec::with_capacity(table.columns.len());
        let mut offset = 0;
        let mut binary = None;
        for (index, col) in table.columns.iter().enumerate() {
            let n = width(col, string_width);
            let start = offset * count + i * n;
            let mut raw = [0u8; 4];
            raw[..n].copy_from_slice(bytes.get(start..start + n)?);
            offset += n;
            let id = u32::from_le_bytes(raw);
            let value = match col.col_type.as_bytes()[0].to_ascii_lowercase() {
                b'v' => {
                    if binary.replace((index, id)).is_some() {
                        return None;
                    }
                    FieldVal::Null
                }
                _ if id == 0 => FieldVal::Null,
                b'i' | b'j' if n == 2 => FieldVal::Int(id as i32 - 0x8000),
                b'i' | b'j' => FieldVal::Int((id ^ 0x8000_0000) as i32),
                _ => {
                    let s = strings.get(id)?;
                    *budget = budget.checked_sub(s.len())?;
                    FieldVal::Str(s.to_owned())
                }
            };
            row.push(value);
        }
        if let Some((index, id)) = binary {
            // Some databases omit the physical id even for a present stream.
            // Lookup is by compound name. A null field with a long key has
            // no representable stream name and remains null.
            let key = stream_name(name, &table.columns, &row);
            if let Some((key, length)) = key
                .as_ref()
                .and_then(|key| storage.object_size(key).map(|n| (key, n)))
            {
                *budget = budget.checked_sub(length)?;
                let data = storage.stream(key, false)?;
                row[index] = FieldVal::Stream { data, pos: 0 };
            } else if id != 0 {
                return None;
            }
        }
        rows.push(row);
    }
    Some(MsiTable { rows, ..table })
}

pub(super) fn database(bytes: &[u8], path: Option<PathBuf>) -> Option<MsiDatabase> {
    read_database(bytes, path, DATABASE)
}

pub(super) fn patch_database(bytes: &[u8]) -> Option<MsiDatabase> {
    read_database(bytes, None, PATCH)
}

fn read_database(bytes: &[u8], path: Option<PathBuf>, class: [u8; 16]) -> Option<MsiDatabase> {
    let storage = Storage::open(bytes)?;
    if storage.clsid() != class || !storage.tables().any(|s| s == "_Tables") {
        return None;
    }
    let strings = Strings::load(&storage)?;
    // Bound expansion of shared string references and binary stream rows.
    // An untrusted package cannot force arbitrary allocations by referring
    // to a single large string or stream from every row.
    let mut budget = bytes
        .len()
        .saturating_mul(64)
        .clamp(1024 * 1024, 512 * 1024 * 1024);
    let names = load_table(
        &storage,
        &strings,
        "_Tables",
        vec![column("Name", 0x2940)?],
        &mut budget,
    )?;
    let schema = load_table(
        &storage,
        &strings,
        "_Columns",
        vec![
            column("Table", 0x2940)?,
            column("Number", 0x2102)?,
            column("Name", 0x0940)?,
            column("Type", 0x0102)?,
        ],
        &mut budget,
    )?;
    let mut definitions: BTreeMap<&str, BTreeMap<i32, MsiColumn>> = BTreeMap::new();
    for row in &names.rows {
        let [FieldVal::Str(name)] = row.as_slice() else {
            return None;
        };
        if name.is_empty()
            || matches!(
                name.as_str(),
                "_Tables" | "_Columns" | "_StringPool" | "_StringData"
            )
            || definitions.insert(name, BTreeMap::new()).is_some()
        {
            return None;
        }
    }
    for row in &schema.rows {
        let [FieldVal::Str(name), FieldVal::Int(index), FieldVal::Str(field), FieldVal::Int(flags)] =
            row.as_slice()
        else {
            return None;
        };
        let def = definitions.get_mut(name.as_str())?;
        if !(1..=255).contains(index) || def.insert(*index, column(field, *flags as u16)?).is_some()
        {
            return None;
        }
    }
    let mut tables = BTreeMap::new();
    for (name, def) in definitions {
        if def.is_empty() || def.last_key_value()?.0 != &(def.len() as i32) {
            return None;
        }
        let columns = def.into_values().collect();
        let table = load_table(&storage, &strings, name, columns, &mut budget)?;
        tables.insert(name.to_owned(), table);
    }
    tables.insert(names.name.clone(), names);
    tables.insert(schema.name.clone(), schema);
    let summary = if storage.has_stream("\u{5}SummaryInformation", false) {
        summary(&storage.stream("\u{5}SummaryInformation", false)?)?
    } else {
        BTreeMap::new()
    };
    Some(MsiDatabase {
        sql: Default::default(),
        path,
        read_only: true,
        image: Some(Default::default()),
        output_copy: false,
        codepage: strings.codepage,
        tables,
        summary,
    })
}

pub(super) fn encode(name: &str, table: bool) -> Option<String> {
    let mut units = Vec::new();
    if table {
        units.push(TABLE_PREFIX);
    }
    let mut chars = name.encode_utf16().peekable();
    let rank = |c| {
        ALPHABET
            .iter()
            .position(|&b| u16::from(b) == c)
            .map(|i| i as u16)
    };
    while let Some(ch) = chars.next() {
        let value = match rank(ch) {
            None => ch,
            Some(low) => match chars.peek().and_then(|&c| rank(c)) {
                None => 0x4800 + low,
                Some(high) => {
                    chars.next();
                    0x3800 + low + (high << 6)
                }
            },
        };
        units.push(value);
        if units.len() > 31 {
            return None;
        }
    }
    // A literal character in the MSI compression alphabet can be
    // reinterpreted as a pair of ASCII characters or a table marker.
    // Reject lossy or aliased directory names before any CFB operation.
    let encoded = String::from_utf16(&units).ok()?;
    let (kind, decoded) = decode_name(&encoded)?;
    (kind == table && decoded == name).then_some(encoded)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn compound_names_must_round_trip_without_table_or_stream_aliases() {
        for name in ["", "A\u{3800}", "A\u{47ff}", "\u{4800}", "\u{483f}", "A\0B"] {
            assert!(encode(name, false).is_none());
            assert!(encode(name, true).is_none());
        }
        assert!(encode("\u{4840}X", false).is_none());
        for table in [true, false] {
            let name = "お菓子.x_y.007";
            let encoded = encode(name, table).unwrap();
            assert_eq!(decode_name(&encoded), Some((table, name.into())));
            assert!(encode(&"xy".repeat(32), table).is_none());
        }
    }

    fn put16(data: &mut [u8], off: usize, n: u16) {
        data[off..off + 2].copy_from_slice(&n.to_le_bytes());
    }
    fn put32(data: &mut [u8], off: usize, n: u32) {
        data[off..off + 4].copy_from_slice(&n.to_le_bytes());
    }

    pub(in crate::misc::msi) fn fixture(
        clsid: [u8; 16],
        entries: Vec<(String, bool, Vec<u8>)>,
    ) -> Vec<u8> {
        use std::io::Write;
        let mut file = create(clsid).unwrap();
        for (name, table, bytes) in entries {
            let raw = if name.starts_with('\u{5}') {
                name
            } else {
                encode(&name, table).unwrap()
            };
            file.create_new_stream(raw)
                .unwrap()
                .write_all(&bytes)
                .unwrap();
        }
        file.flush().unwrap();
        file.into_inner().into_inner()
    }

    fn summary_stream() -> Vec<u8> {
        let mut stream = vec![0u8; 108];
        put16(&mut stream, 0, 0xfffe);
        put32(&mut stream, 24, 1);
        stream[28..44].copy_from_slice(&SUMMARY);
        put32(&mut stream, 44, 48);
        let sec = &mut stream[48..];
        for (i, value) in [60, 3, 1, 32, 2, 40, 14, 52, 2, 1252, 30, 4]
            .into_iter()
            .enumerate()
        {
            put32(sec, i * 4, value);
        }
        sec[48..52].copy_from_slice(b"caf\0");
        put32(sec, 52, 3);
        put32(sec, 56, 200);
        stream
    }

    fn package() -> Vec<u8> {
        let mut pool = 1252u32.to_le_bytes().to_vec();
        let mut data = Vec::new();
        let labels: &[&[u8]] = &[
            b"Property",
            b"Value",
            b"ProductName",
            b"Caf\xe9",
            b"ProductLanguage",
            b"1036",
            b"Blobs",
            b"Id",
            b"FileSize",
            b"Data",
        ];
        for label in labels {
            pool.extend_from_slice(&(label.len() as u16).to_le_bytes());
            pool.extend_from_slice(&1u16.to_le_bytes());
            data.extend_from_slice(label);
        }
        fn packed(words: &[u16]) -> Vec<u8> {
            words.iter().flat_map(|x| x.to_le_bytes()).collect()
        }
        // Two multicolumn tables. The column ids, names and types are
        // deliberately out of row order to exercise schema reconstruction.
        let columns = packed(&[
            1, 1, 7, 7, 7, 0x8002, 0x8001, 0x8001, 0x8003, 0x8002, 2, 1, 8, 10, 9, 0x8f00, 0xad48,
            0xa502, 0x9900, 0x8104,
        ]);
        let mut blob = packed(&[0x8007]);
        blob.extend_from_slice(&(0x8000_0000u32 ^ 56789).to_le_bytes());
        blob.extend_from_slice(&1u16.to_le_bytes());
        fixture(
            DATABASE,
            vec![
                ("_StringPool".into(), true, pool),
                ("_StringData".into(), true, data),
                ("_Tables".into(), true, packed(&[1, 7])),
                ("_Columns".into(), true, columns),
                ("Property".into(), true, packed(&[3, 5, 4, 6])),
                ("Blobs".into(), true, blob),
                ("Blobs.7".into(), false, vec![0xa5; 4096]),
                ("\u{5}SummaryInformation".into(), false, summary_stream()),
            ],
        )
    }

    #[test]
    fn physical_msi_reads_real_property_table_schema_summary_and_binary_fields() {
        let file = package();
        let path = std::env::temp_dir().join(format!("pf-compound-{}.msi", std::process::id()));
        std::fs::write(&path, &file).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test("D:", path.parent().unwrap());
        let name = to_wide_z(&format!(
            r"D:\{}",
            path.file_name().unwrap().to_str().unwrap()
        ));
        unsafe {
            let mut db = 0;
            assert_eq!(
                MsiOpenDatabaseW(name.as_ptr(), MSIDBOPEN_TRANSACT as LPCWSTR, &mut db),
                ERROR_SUCCESS
            );
            assert_eq!(MsiGetDatabaseState(db), MSIDBSTATE_WRITE);
            assert_eq!(MsiCloseHandle(db), ERROR_SUCCESS);
            assert_eq!(MsiVerifyPackageW(name.as_ptr()), 0);
            assert_eq!(MsiOpenDatabaseW(name.as_ptr(), null(), &mut db), 0);
            let mut summary = 0;
            assert_eq!(MsiGetSummaryInformationW(db, null(), 0, &mut summary), 0);
            let (mut ty, mut number) = (0, 0);
            assert_eq!(
                MsiSummaryInfoGetPropertyW(
                    summary,
                    1,
                    &mut ty,
                    &mut number,
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                0
            );
            assert_eq!((ty, number), (2, 1252));
            assert_eq!(
                MsiSummaryInfoGetPropertyA(
                    summary,
                    14,
                    &mut ty,
                    &mut number,
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                0
            );
            assert_eq!((ty, number), (3, 200));
            let mut session = 0;
            assert_eq!(
                MsiOpenPackageW(to_wide_z(&format!("#{db}")).as_ptr(), &mut session),
                0
            );
            assert_eq!(MsiGetLanguage(session), 1036);
            assert_eq!(
                MsiSetPropertyA(
                    session,
                    c"ProductName".as_ptr().cast(),
                    c"SessionName".as_ptr().cast()
                ),
                0
            );
            let mut out = [0u8; 24];
            let mut len = out.len() as u32;
            assert_eq!(
                MsiGetProductPropertyA(
                    session,
                    b"ProductName\0".as_ptr(),
                    out.as_mut_ptr(),
                    &mut len
                ),
                0
            );
            assert_eq!(read_ansi_z(out.as_ptr(), 24), "Café");
            len = 24;
            assert_eq!(
                MsiGetPropertyA(
                    session,
                    b"ProductName\0".as_ptr(),
                    out.as_mut_ptr(),
                    &mut len
                ),
                0
            );
            assert_eq!(read_ansi_z(out.as_ptr(), 24), "SessionName");
            let mut view = 0;
            let sql = b"SELECT * FROM Blobs\0";
            assert_eq!(MsiDatabaseOpenViewA(db, sql.as_ptr(), &mut view), 0);
            let mut row = 0;
            assert_eq!(MsiViewGetColumnInfo(view, MSICOLINFO_TYPES, &mut row), 0);
            len = 24;
            assert_eq!(MsiRecordGetStringA(row, 3, out.as_mut_ptr(), &mut len), 0);
            assert_eq!(&out[..len as usize], b"V0");
            assert_eq!(MsiCloseHandle(row), 0);
            assert_eq!(MsiViewExecute(view, 0), 0);
            assert_eq!(MsiViewFetch(view, &mut row), 0);
            assert_eq!(MsiRecordGetInteger(row, 1), 7);
            assert_eq!(MsiRecordGetInteger(row, 2), 56789);
            assert_eq!(MsiRecordDataSize(row, 3), 4096);
            len = 24;
            assert_eq!(MsiRecordReadStream(row, 3, out.as_mut_ptr(), &mut len), 0);
            assert_eq!(out, [0xa5; 24]);
            assert_eq!(
                MsiViewModify(view, MSIMODIFY_DELETE, row),
                ERROR_ACCESS_DENIED
            );
            for h in [row, view, session, summary, db] {
                assert_eq!(MsiCloseHandle(h), 0);
            }
        }
        assert_eq!(std::fs::read(&path).unwrap(), file);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn compound_rejects_unrelated_truncated_cyclic_or_oversized_streams() {
        let file = package();
        assert!(database(&file, None).is_some());
        for n in [0, 8, 511, 512, 1024, 2048, file.len() - 1, file.len() - 512] {
            assert!(database(&file[..n], None).is_none(), "n={n}");
        }
        let directory = u32_at(&file, 48).unwrap() as usize;
        let fat = (1 + u32_at(&file, 76).unwrap() as usize) * 512;
        let start = (1 + directory) * 512;
        let mut corrupt = file.clone();
        corrupt[start + 80..start + 96].fill(0);
        assert!(database(&corrupt, None).is_none());
        for (off, value) in [
            (fat + 4 * directory, directory as u32), // Directory FAT cycle
            (start + 128 + 72, 1),                   // Sibling cycle
            (start + 256 + 120, u32::MAX),           // Impossible stream length
            (44, u32::MAX),                          // Impossible FAT sector count
        ] {
            let mut corrupt = file.clone();
            put32(&mut corrupt, off, value);
            assert!(database(&corrupt, None).is_none(), "offset={off}");
        }
        let mut short = summary_stream();
        put32(&mut short, 48 + 36, 65001);
        put32(&mut short, 48 + 44, u32::MAX);
        assert!(summary(&short).is_none());
    }

    #[test]
    fn extended_string_ids_and_empty_pool_slots_keep_their_indexes() {
        let pool = [0x8000_0000, 0x0001_0001, 0, 0x0001_0002]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let file = fixture(
            DATABASE,
            vec![
                ("_StringPool".into(), true, pool),
                ("_StringData".into(), true, b"xyz".to_vec()),
            ],
        );
        let storage = Storage::open(&file).unwrap();
        let strings = Strings::load(&storage).unwrap();
        assert_eq!(strings.width, 3);
        assert_eq!(strings.get(1), Some("x"));
        assert_eq!(strings.get(2), None);
        assert_eq!(strings.get(3), Some("yz"));
        assert_eq!(strings.get(4), None);
    }
}
