// SPDX-License-Identifier: LGPL-2.1-or-later
// Installer database storage adapted from Wine 12.0-rc2 dlls/msi/{table.c,
// string.c,msiquery.c,msipriv.h}. Copyright 2002–2005 Mike McCormack,
// 2007 Robert Shearman, 2010 Hans Leidekker for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Compose a complete MSI in memory before replacing the destination.
//! Existing documents retain their opaque streams, cabinets and substorages.

use super::*;
use interchange::{column_flags, encode_summary, StringPool};
use std::io::Write;

type Compound = ms_cfb::CompoundFile<Cursor<Vec<u8>>>;

const SUMMARY_STREAM: &str = "\u{5}SummaryInformation";

#[derive(Debug)]
struct Source {
    data: Vec<u8>,
    replace: Option<Vec<String>>,
}

/// An opened MSI owns an immutable baseline. Every commit replaces the
/// baseline's table and row streams with the current persistent state. Thus
/// dropping an OBJECT row cannot leave stale data behind on the next commit.
#[derive(Clone, Debug, Default)]
pub(in crate::misc::msi) struct Image(Option<Arc<Source>>);

impl Image {
    /// Keep the original bytes for embedded transforms. A read-only image
    /// must never be used as a writable baseline, even for an unsigned MSI.
    pub(in crate::misc::msi) fn read_only(data: Vec<u8>) -> Self {
        Self(Some(Arc::new(Source {
            data,
            replace: None,
        })))
    }

    pub(in crate::misc::msi) fn bytes(&self) -> Option<&[u8]> {
        self.0.as_ref().map(|s| s.data.as_slice())
    }

    pub(in crate::misc::msi) fn managed_streams(&self) -> impl Iterator<Item = String> + '_ {
        self.0
            .as_ref()
            .and_then(|source| source.replace.as_ref())
            .into_iter()
            .flatten()
            .filter_map(|name| {
                let (table, decoded) = decode_name(name)?;
                (!table).then_some(decoded)
            })
    }

    pub(in crate::misc::msi) fn opened(data: Vec<u8>, db: &MsiDatabase) -> Option<Self> {
        let storage = Storage::open(&data)?;
        if storage.streams().any(|(name, _)| {
            name.eq_ignore_ascii_case("\u{5}DigitalSignature")
                || name.eq_ignore_ascii_case("\u{5}MsiDigitalSignatureEx")
        }) {
            // Never drop or invalidate an existing package signature.
            return None;
        }
        let mut replace = Vec::new();
        for (name, stream) in &storage.tables {
            if !db.tables.contains_key(name)
                && !matches!(name.as_str(), "_StringPool" | "_StringData")
            {
                // This stream may contain references to the original pool.
                return None;
            }
            replace.push(stream.name.clone());
        }
        if let Some(entry) = storage.streams.get(SUMMARY_STREAM) {
            let raw = storage.stream(SUMMARY_STREAM, false)?;
            let offset = u32_at(&raw, 44)? as usize;
            if db.summary.len() != u32_at(&raw, offset + 4)? as usize {
                // Keep unknown property types readable, but refuse a rewrite
                // which would silently discard their values.
                return None;
            }
            replace.push(entry.name.clone());
        }
        for table in persistent_tables(db) {
            for column in &table.columns {
                column_flags(column)?;
            }
            for row in &table.rows {
                if row
                    .iter()
                    .any(|value| matches!(value, FieldVal::Stream { .. }))
                {
                    let name = stream_name(&table.name, &table.columns, row)?;
                    replace.push(storage.streams.get(&name)?.name.clone());
                }
            }
        }
        drop(storage);
        Some(Self(Some(Arc::new(Source {
            data,
            replace: Some(replace),
        }))))
    }

    fn start(&self) -> Option<Compound> {
        let Some(source) = &self.0 else {
            return create(DATABASE);
        };
        let replace = source.replace.as_ref()?;
        let mut file = ms_cfb::CompoundFile::open(Cursor::new(source.data.clone())).ok()?;
        for name in replace {
            file.remove_stream(name).ok()?;
        }
        Some(file)
    }
}

fn persistent_tables(db: &MsiDatabase) -> impl Iterator<Item = &MsiTable> {
    db.tables.values().filter(|t| {
        t.persistent && !matches!(t.name.as_str(), "_Tables" | "_Columns" | "_TransformView")
    })
}

/// Both the SQL catalog views and on-disk metadata derive from the same
/// schema. The two catalog tables describe user tables, never themselves.
pub(in crate::misc::msi) fn catalogs(db: &MsiDatabase) -> Option<[MsiTable; 2]> {
    let mut names = MsiTable {
        name: "_Tables".into(),
        columns: vec![column("Name", 0x2940)?],
        rows: Vec::new(),
        persistent: true,
    };
    let mut schema = MsiTable {
        name: "_Columns".into(),
        columns: vec![
            column("Table", 0x2940)?,
            column("Number", 0x2102)?,
            column("Name", 0x0940)?,
            column("Type", 0x0102)?,
        ],
        rows: Vec::new(),
        persistent: true,
    };
    for table in persistent_tables(db) {
        if table.name.is_empty() || !(1..=255).contains(&table.columns.len()) {
            return None;
        }
        names.rows.push(vec![FieldVal::Str(table.name.clone())]);
        for (i, col) in table.columns.iter().enumerate() {
            if col.col_type.starts_with(['g', 'G', 'j', 'J']) {
                break;
            }
            if col.name.is_empty() {
                return None;
            }
            schema.rows.push(vec![
                FieldVal::Str(table.name.clone()),
                FieldVal::Int(i as i32 + 1),
                FieldVal::Str(col.name.clone()),
                FieldVal::Int(i32::from(column_flags(col)?)),
            ]);
        }
    }
    Some([names, schema])
}

fn stream(file: &mut Compound, name: &str, table: bool, bytes: &[u8]) -> Option<()> {
    if name.contains(['\0', '/', '\\', ':', '!']) {
        return None;
    }
    let encoded = encode(name, table)?;
    file.create_new_stream(encoded).ok()?.write_all(bytes).ok()
}

fn write_table(file: &mut Compound, table: &MsiTable, pool: &StringPool) -> Option<()> {
    let stride: usize = table
        .columns
        .iter()
        .map(|col| width(col, pool.width()))
        .sum();
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(table.rows.len().checked_mul(stride)?)
        .ok()?;
    // Table stream layout is column-major. Integer zero denotes NULL.
    for (index, col) in table.columns.iter().enumerate() {
        let kind = col.col_type.as_bytes().first()?.to_ascii_lowercase();
        let n = width(col, pool.width());
        for row in &table.rows {
            let raw = match (kind, row.get(index)?) {
                (_, FieldVal::Null) => 0,
                (b's' | b'l', FieldVal::Str(text)) => pool.id(text)?,
                (b'i', FieldVal::Int(value)) if n == 2 && (-32767..=32767).contains(value) => {
                    (*value + 0x8000) as u32
                }
                (b'i', FieldVal::Int(value)) if n == 4 && *value != MSI_NULL_INTEGER => {
                    (*value as u32) ^ 0x8000_0000
                }
                (b'v', FieldVal::Stream { data, .. }) => {
                    let key = stream_name(&table.name, &table.columns, row)?;
                    stream(file, &key, false, data)?;
                    1
                }
                _ => return None,
            };
            bytes.extend_from_slice(&raw.to_le_bytes()[..n]);
        }
    }
    stream(file, &table.name, true, &bytes)
}

pub(in crate::misc::msi) fn package(db: &MsiDatabase) -> Option<Vec<u8>> {
    let mut file = db.image.as_ref()?.start()?;
    let catalogs = catalogs(db)?;
    let persistent = persistent_tables(db)
        .map(|table| db.sql.persistent(table))
        .collect::<Vec<_>>();
    let tables = || {
        catalogs
            .iter()
            .chain(persistent.iter().map(|table| table.as_ref()))
    };
    if !interchange::unique_objects(tables()) {
        return None;
    }
    let mut pool = StringPool::new(db.codepage);
    // Determine the final string reference width before encoding any table.
    for table in tables() {
        for row in &table.rows {
            if row.len() != table.columns.len() {
                return None;
            }
            for value in row {
                if let FieldVal::Str(text) = value {
                    pool.intern(text)?;
                }
            }
        }
    }
    for table in tables() {
        write_table(&mut file, table, &pool)?;
    }
    let (pool, data) = pool.into_streams()?;
    stream(&mut file, "_StringPool", true, &pool)?;
    stream(&mut file, "_StringData", true, &data)?;
    if !db.output_copy {
        file.create_new_stream(SUMMARY_STREAM)
            .ok()?
            .write_all(&encode_summary(&db.summary)?)
            .ok()?;
    }
    file.flush().ok()?;
    Some(file.into_inner().into_inner())
}
