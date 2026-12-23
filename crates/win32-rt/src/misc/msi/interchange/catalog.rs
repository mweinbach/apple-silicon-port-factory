// SPDX-License-Identifier: LGPL-2.1-or-later
// Temporary storage view behavior adapted from Wine 12.0-rc2
// dlls/msi/{streams.c,storages.c,tests/db.c}. Copyright 2007–2008
// James Hawkins and 2015 Hans Leidekker for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Read the open package's direct non-table streams and child storages.
//! Named streams are snapshots. A fetched record always begins at offset zero.

use super::*;
use std::io::Cursor;

const STREAMS: &str = "_Streams";
const STORAGES: &str = "_Storages";
const SUMMARY_STREAM: &str = "\u{5}SummaryInformation";

pub(super) fn has_objects(table: &MsiTable) -> bool {
    table.columns.iter().any(|c| c.col_type.starts_with(['V', 'v']))
}

// The physical OBJECT name concatenates the table and primary keys with
// periods. Distinct row keys can map to the same stream. Check null rows too:
// Wine's msi_view_refresh_row calls TABLE_fetch_stream by name without first
// reading the integer in the table. An alias would turn NULL into another
// row's payload on reopen. Two nulls do not own a stream and can coexist.
pub(super) fn object_id(table: &MsiTable, row: &[FieldVal]) -> Option<(usize, String)> {
    let name = compound::stream_name(&table.name, &table.columns, row)?;
    if name.contains(['\0', '/', '\\', ':', '!']) {
        return None;
    }
    let encoded = compound::encode(&name, false)?;
    Some((encoded.encode_utf16().count(), encoded.to_uppercase()))
}

pub(super) fn unique_object_rows<'a>(
    tables: impl IntoIterator<Item = (&'a MsiTable, &'a [Vec<FieldVal>])>,
) -> bool {
    let mut names = HashSet::new();
    let mut nullable = Vec::new();
    for (table, rows) in tables {
        let mut columns = table
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.col_type.starts_with(['V', 'v']));
        let Some((index, column)) = columns.next() else {
            continue;
        };
        if column.is_key || columns.next().is_some() {
            return false;
        }
        let mut has_null = false;
        for row in rows {
            match row.get(index) {
                Some(FieldVal::Null) => has_null = true,
                Some(FieldVal::Stream { .. }) => {
                    let Some(id) = object_id(table, row) else {
                        return false;
                    };
                    if !names.insert(id) {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        if has_null {
            nullable.push((table, rows, index));
        }
    }
    if names.is_empty() {
        return true;
    }
    // Keep only live stream names in memory, even for a large sparse table.
    nullable.into_iter().all(|(table, rows, index)| {
        rows.iter().all(|row| {
            !matches!(row.get(index), Some(FieldVal::Null))
                || !object_id(table, row).is_some_and(|id| names.contains(&id))
        })
    })
}

pub(in crate::misc::msi) fn unique_objects<'a>(tables: impl IntoIterator<Item = &'a MsiTable>) -> bool {
    unique_object_rows(tables.into_iter().map(|table| (table, table.rows.as_slice())))
}

pub(in crate::misc::msi) fn storage_schema(name: &str) -> MsiTable {
    // Both views report s62, V0 through MsiViewGetColumnInfo. OLE limits
    // physical storage names to 31 UTF-16 code units.
    let name = if name.eq_ignore_ascii_case(STORAGES) {
        STORAGES
    } else {
        STREAMS
    };
    MsiTable {
        name: name.into(),
        columns: vec![
            MsiColumn {
                name: "Name".into(),
                col_type: "s62".into(),
                is_key: true,
            },
            MsiColumn {
                name: "Data".into(),
                col_type: "V0".into(),
                is_key: false,
            },
        ],
        rows: Vec::new(),
        persistent: false,
    }
}

struct Entries {
    remaining: usize,
    data: BTreeMap<String, FieldVal>,
}

impl Entries {
    // Charge the copied bytes, row, and tree entry before allocating or
    // reading a stream. Nested storage data is never materialized.
    fn insert(
        &mut self,
        name: &str,
        length: usize,
        value: impl FnOnce() -> MsiResult<FieldVal>,
    ) -> MsiResult<()> {
        if name.is_empty() || name.encode_utf16().count() > 62 || self.data.contains_key(name) {
            return Err(ERROR_INVALID_DATA);
        }
        let overhead = 2 * std::mem::size_of::<FieldVal>()
            + std::mem::size_of::<Vec<FieldVal>>()
            + std::mem::size_of::<(String, FieldVal)>()
            + name.len();
        self.remaining = self
            .remaining
            .checked_sub(overhead)
            .and_then(|n| n.checked_sub(length))
            .ok_or(ERROR_OUTOFMEMORY)?;
        self.data.insert(name.to_owned(), value()?);
        Ok(())
    }

    fn storages(&mut self, bytes: &[u8]) -> MsiResult<()> {
        let file = ms_cfb::CompoundFile::open(Cursor::new(bytes)).map_err(|_| ERROR_INVALID_DATA)?;
        if !matches!(
            file.root_entry().clsid().to_bytes_le(),
            compound::DATABASE | compound::PATCH
        ) {
            return Err(ERROR_INVALID_DATA);
        }
        for item in file.read_root_storage().filter(ms_cfb::Entry::is_storage) {
            // _Storages permits testing for existence only. A NULL field
            // makes MsiRecordReadStream return ERROR_INVALID_DATA and size 0.
            self.insert(item.name(), 0, || Ok(FieldVal::Null))?;
        }
        Ok(())
    }

    fn streams(&mut self, db: &MsiDatabase) -> MsiResult<()> {
        let mut physical_summary = false;
        let mut new_summary = !db.output_copy && !db.summary.is_empty();
        if let Some((image, bytes)) = db.image.as_ref().and_then(|i| Some((i, i.bytes()?))) {
            let storage = compound::Storage::open(bytes).ok_or(ERROR_INVALID_DATA)?;
            if !matches!(storage.clsid(), compound::DATABASE | compound::PATCH) {
                return Err(ERROR_INVALID_DATA);
            }
            let replaced = image.managed_streams().collect::<HashSet<_>>();
            for (name, size) in storage.streams() {
                if name == SUMMARY_STREAM {
                    if db.output_copy {
                        continue;
                    }
                    physical_summary = true;
                    new_summary = false;
                } else if replaced.contains(name) {
                    // A writable image owns the old payload of every OBJECT.
                    // Its current row may have changed or been deleted.
                    continue;
                }
                self.insert(name, size, || {
                    let data = storage.stream(name, false).ok_or(ERROR_INVALID_DATA)?;
                    Ok(FieldVal::Stream { data, pos: 0 })
                })?;
            }
            if db.read_only {
                return Ok(());
            }
        }

        if physical_summary {
            // Preserve the byte-for-byte original stream until a summary
            // edit actually changes a property. This keeps OLEPS headers
            // and padding intact for an unmodified document.
            let Some(FieldVal::Stream { data, .. }) = self.data.get(SUMMARY_STREAM) else {
                return Err(ERROR_INVALID_DATA);
            };
            let original = compound::summary(data).ok_or(ERROR_INVALID_DATA)?;
            if !same_properties(&original, &db.summary) {
                self.remaining += data.len();
                self.data.remove(SUMMARY_STREAM);
                new_summary = true;
            }
        }
        if new_summary {
            let data = encode_summary(&db.summary).ok_or(ERROR_INVALID_DATA)?;
            self.insert(SUMMARY_STREAM, data.len(), || {
                Ok(FieldVal::Stream { data, pos: 0 })
            })?;
        }
        for table in db.tables.values().filter(|t| t.persistent && data_table(&t.name)) {
            let Some(object) = table
                .columns
                .iter()
                .position(|c| c.col_type.starts_with(['V', 'v']))
            else {
                continue;
            };
            for row in &table.rows {
                let data = match row.get(object) {
                    Some(FieldVal::Null) => continue,
                    Some(FieldVal::Stream { data, .. }) => data,
                    _ => return Err(ERROR_INVALID_DATA),
                };
                let name =
                    compound::stream_name(&table.name, &table.columns, row).ok_or(ERROR_INVALID_DATA)?;
                self.insert(&name, data.len(), || {
                    Ok(FieldVal::Stream {
                        data: data.clone(),
                        pos: 0,
                    })
                })?;
            }
        }
        Ok(())
    }
}

fn same_properties(a: &BTreeMap<u32, SummaryProp>, b: &BTreeMap<u32, SummaryProp>) -> bool {
    a.len() == b.len()
        && a.iter().all(|(id, x)| match (x, b.get(id)) {
            (SummaryProp::Int(x), Some(SummaryProp::Int(y))) => x == y,
            (SummaryProp::Str(x), Some(SummaryProp::Str(y))) => x == y,
            (SummaryProp::FileTime(x), Some(SummaryProp::FileTime(y))) => x.to_u64() == y.to_u64(),
            _ => false,
        })
}

pub(in crate::misc::msi) fn storage_table(db: &MsiDatabase, name: &str) -> MsiResult<MsiTable> {
    let mut entries = Entries {
        remaining: IMPORT_BUDGET,
        data: BTreeMap::new(),
    };
    if name.eq_ignore_ascii_case(STORAGES) {
        if let Some(bytes) = db.image.as_ref().and_then(|image| image.bytes()) {
            entries.storages(bytes)?;
        }
    } else if name.eq_ignore_ascii_case(STREAMS) {
        entries.streams(db)?;
    } else {
        return Err(ERROR_INVALID_TABLE);
    }
    let mut table = storage_schema(name);
    table.rows = entries
        .data
        .into_iter()
        .map(|(name, data)| vec![FieldVal::Str(name), data])
        .collect();
    Ok(table)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Db, TestDir};
    use super::*;
    use std::fs;

    fn package() -> Vec<u8> {
        let mut db = MsiDatabase::new(None, false);
        db.summary.insert(1, SummaryProp::Int(1252));
        db.summary.insert(2, SummaryProp::Str("Original".into()));
        db.tables.insert(
            "Binary".into(),
            MsiTable {
                name: "Binary".into(),
                columns: vec![
                    MsiColumn {
                        name: "Name".into(),
                        col_type: "s72".into(),
                        is_key: true,
                    },
                    MsiColumn {
                        name: "Data".into(),
                        col_type: "V0".into(),
                        is_key: false,
                    },
                ],
                rows: vec![
                    vec![
                        FieldVal::Str("First".into()),
                        FieldVal::Stream {
                            data: vec![0, 1, 2, 3],
                            pos: 0,
                        },
                    ],
                    vec![
                        FieldVal::Str("Second".into()),
                        FieldVal::Stream {
                            data: vec![4, 5],
                            pos: 0,
                        },
                    ],
                ],
                persistent: true,
            },
        );
        let bytes = compound::write::package(&db).unwrap();
        let mut file = ms_cfb::CompoundFile::open(Cursor::new(bytes)).unwrap();
        file.create_new_stream(compound::encode("cab.1", false).unwrap())
            .unwrap()
            .write_all(&[0xde, 0xad, 0xbe, 0xef])
            .unwrap();
        file.create_storage("Embedded").unwrap();
        file.create_storage("Embedded/Nested").unwrap();
        file.create_new_stream("Embedded/Private")
            .unwrap()
            .write_all(b"not direct")
            .unwrap();
        file.flush().unwrap();
        file.into_inner().into_inner()
    }

    fn store(dir: &TestDir) -> String {
        fs::write(dir.root.join("source.msi"), package()).unwrap();
        format!("{}\\source.msi", dir.folder.trim_end_matches('\0'))
    }

    fn data<'a>(table: &'a MsiTable, name: &str) -> Option<&'a [u8]> {
        table.rows.iter().find_map(|r| match r.as_slice() {
            [FieldVal::Str(key), FieldVal::Stream { data, pos: 0 }] if key == name => Some(data.as_slice()),
            _ => None,
        })
    }

    #[test]
    fn snapshots_list_only_direct_non_table_streams_and_do_not_materialize_storages() {
        let dir = TestDir::new();
        let path = store(&dir);
        let db = storage::open(&path, MSIDBOPEN_READONLY, None, false).unwrap();
        let physical = compound::Storage::open(db.image.as_ref().unwrap().bytes().unwrap()).unwrap();
        let streams = storage_table(&db, "_sTrEaMs").unwrap();
        assert_eq!(streams.name, STREAMS);
        assert!(!streams.persistent);
        assert_eq!(streams.rows.len(), 4);
        assert_eq!(data(&streams, "cab.1"), Some([0xde, 0xad, 0xbe, 0xef].as_slice()));
        assert_eq!(data(&streams, "Binary.First"), Some([0, 1, 2, 3].as_slice()));
        assert_eq!(
            data(&streams, SUMMARY_STREAM),
            physical.stream(SUMMARY_STREAM, false).as_deref()
        );
        assert!(data(&streams, "Private").is_none());
        assert!(data(&streams, "_StringPool").is_none());
        let storages = storage_table(&db, "_storages").unwrap();
        assert_eq!(storages.name, STORAGES);
        assert_eq!(
            storages.rows,
            [vec![FieldVal::Str("Embedded".into()), FieldVal::Null]]
        );
        for table in [streams, storages] {
            assert_eq!(table.columns[0].col_type, "s62");
            assert_eq!(table.columns[1].col_type, "V0");
            assert!(table.columns[0].is_key && !table.columns[1].is_key);
        }
        assert!(matches!(storage_table(&db, "Unknown"), Err(ERROR_INVALID_TABLE)));
    }

    #[test]
    fn sql_exposes_binary_streams_but_only_storage_names_and_rejects_mutation() {
        let dir = TestDir::new();
        let path = format!("{}\0", store(&dir));
        let original = fs::read(dir.root.join("source.msi")).unwrap();
        unsafe {
            for mode in [MSIDBOPEN_READONLY, MSIDBOPEN_TRANSACT] {
                let mut handle = 0;
                assert_eq!(
                    MsiOpenDatabaseA(path.as_ptr(), mode as LPCSTR, &mut handle),
                    ERROR_SUCCESS
                );
                let db = Db(handle);
                for (table, name) in [(STREAMS, "cab.1"), (STORAGES, "Embedded")] {
                    let query = format!("SELECT Name, Data FROM {table} WHERE Name = '{name}'\0");
                    assert_eq!(
                        MsiDatabaseIsTablePersistentA(db.0, format!("{table}\0").as_ptr()),
                        MSICONDITION_NONE
                    );
                    let mut view = 0;
                    assert_eq!(
                        MsiDatabaseOpenViewA(db.0, query.as_ptr(), &mut view),
                        ERROR_SUCCESS
                    );
                    let mut record = 0;
                    assert_eq!(
                        MsiViewGetColumnInfo(view, MSICOLINFO_TYPES, &mut record),
                        ERROR_SUCCESS
                    );
                    for (field, expected) in [(1, "s62"), (2, "V0")] {
                        let mut text = [0xcc; 8];
                        let mut count = text.len() as u32;
                        assert_eq!(
                            MsiRecordGetStringA(record, field, text.as_mut_ptr(), &mut count),
                            ERROR_SUCCESS
                        );
                        assert_eq!(&text[..count as usize], expected.as_bytes());
                    }
                    assert_eq!(MsiCloseHandle(record), ERROR_SUCCESS);
                    assert_eq!(MsiViewExecute(view, 0), ERROR_SUCCESS);
                    assert_eq!(MsiViewFetch(view, &mut record), ERROR_SUCCESS);
                    let mut bytes = [0xcc; 6];
                    let mut count = bytes.len() as u32;
                    let status = MsiRecordReadStream(record, 2, bytes.as_mut_ptr(), &mut count);
                    if table == STREAMS {
                        assert_eq!(status, ERROR_SUCCESS);
                        assert_eq!(count, 4);
                        assert_eq!(bytes, [0xde, 0xad, 0xbe, 0xef, 0xcc, 0xcc]);
                        assert_eq!(MsiViewModify(view, MSIMODIFY_REFRESH, record), ERROR_SUCCESS);
                        count = 2;
                        assert_eq!(
                            MsiRecordReadStream(record, 2, bytes.as_mut_ptr().add(4), &mut count),
                            ERROR_SUCCESS
                        );
                        assert_eq!(&bytes[4..], &[0xde, 0xad]);
                    } else {
                        assert_eq!(status, ERROR_INVALID_DATA);
                        assert_eq!(count, 0);
                        assert_eq!(bytes, [0xcc; 6]);
                    }
                    assert_eq!(MsiViewModify(view, MSIMODIFY_DELETE, record), ERROR_ACCESS_DENIED);
                    assert_eq!(MsiCloseHandle(record), ERROR_SUCCESS);
                    assert_eq!(MsiViewFetch(view, &mut record), ERROR_NO_MORE_ITEMS);
                    assert_eq!(MsiCloseHandle(view), ERROR_SUCCESS);
                }
            }
        }
        assert_eq!(fs::read(dir.root.join("source.msi")).unwrap(), original);
    }

    #[test]
    fn writable_snapshots_overlay_current_rows_without_reintroducing_removed_payloads() {
        let dir = TestDir::new();
        let path = store(&dir);
        let mut db = storage::open(&path, MSIDBOPEN_TRANSACT, None, false).unwrap();
        let before = storage_table(&db, STREAMS).unwrap();
        assert_eq!(data(&before, "Binary.Second"), Some([4, 5].as_slice()));
        let binary = db.tables.get_mut("Binary").unwrap();
        binary.rows.pop();
        binary.rows[0][1] = FieldVal::Stream {
            data: vec![9, 8, 7],
            pos: 2,
        };
        db.summary.insert(2, SummaryProp::Str("Replaced".into()));
        let after = storage_table(&db, STREAMS).unwrap();
        assert_eq!(data(&after, "Binary.First"), Some([9, 8, 7].as_slice()));
        assert_eq!(data(&after, "Binary.Second"), None);
        assert_eq!(data(&before, "Binary.First"), Some([0, 1, 2, 3].as_slice()));
        let props = compound::summary(data(&after, SUMMARY_STREAM).unwrap()).unwrap();
        assert!(matches!(props.get(&2), Some(SummaryProp::Str(v)) if v == "Replaced"));
        assert_eq!(data(&before, "cab.1"), data(&after, "cab.1"));
        assert_eq!(
            db.image.as_ref().unwrap().bytes().unwrap(),
            fs::read(dir.root.join("source.msi")).unwrap()
        );
        let mut small = Entries {
            remaining: 2,
            data: BTreeMap::new(),
        };
        assert_eq!(small.streams(&db), Err(ERROR_OUTOFMEMORY));
        assert!(small.data.is_empty());

        let fresh = MsiDatabase::new(None, false);
        assert!(storage_table(&fresh, STREAMS).unwrap().rows.is_empty());
        assert!(storage_table(&fresh, STORAGES).unwrap().rows.is_empty());
    }
}
