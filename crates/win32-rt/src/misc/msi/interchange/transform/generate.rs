// SPDX-License-Identifier: LGPL-2.1-or-later
// Record format adapted from Wine 12.0-rc2 dlls/msi/{table.c,tests/db.c}.
// Copyright 2002-2005 Mike McCormack for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Diff two database snapshots using typed primary keys. Windows Installer
//! stores changes in row-major MST streams, with no summary until requested.

use super::*;

const ERROR_NO_DATA: u32 = 232;

enum Item {
    Word(u16),
    Long(u32),
    String(u32),
}

impl Item {
    fn write(self, output: &mut impl Write, width: usize) -> std::io::Result<()> {
        match self {
            Self::Word(n) => output.write_all(&n.to_le_bytes()),
            Self::Long(n) => output.write_all(&n.to_le_bytes()),
            Self::String(id) => output.write_all(&id.to_le_bytes()[..width]),
        }
    }
}

// Delta borrows object payloads until encoding finishes. Keep any tables
// with temporary fields projected out alive for that entire interval.
struct Snapshot<'a> {
    db: &'a MsiDatabase,
    tables: BTreeMap<&'a str, Cow<'a, MsiTable>>,
}

impl<'a> Snapshot<'a> {
    fn new(db: &'a MsiDatabase) -> Self {
        Self {
            db,
            tables: persistent_tables(db).collect(),
        }
    }
}

struct Delta<'a> {
    strings: StringPool,
    tables: Vec<Item>,
    columns: Vec<Item>,
    rows: BTreeMap<&'a str, Vec<Item>>,
    objects: BTreeMap<String, &'a [u8]>,
    budget: usize,
}

impl<'a> Delta<'a> {
    fn string(&mut self, value: &str) -> MsiResult<Item> {
        Ok(Item::String(
            self.strings
                .intern(value)
                .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?,
        ))
    }

    fn table(&mut self, name: &str, add: bool) -> MsiResult<()> {
        let id = self.string(name)?;
        self.tables.extend([Item::Word(if add { 0x0101 } else { 0 }), id]);
        Ok(())
    }

    fn column(&mut self, table: &MsiTable, number: Option<u16>, column: &MsiColumn) -> MsiResult<()> {
        let name = self.string(&table.name)?;
        let index = number.map_or(0, |n| n ^ 0x8000);
        let id = self.string(&column.name)?;
        let bits = column_flags(column).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
        self.columns.extend([
            Item::Word(0x0401),
            name,
            Item::Word(index),
            id,
            Item::Word(bits ^ 0x8000),
        ]);
        Ok(())
    }

    fn row(&mut self, table: &'a MsiTable, row: &'a [FieldVal], mask: u16) -> MsiResult<()> {
        charge(&mut self.budget, (row.len() + 1) * std::mem::size_of::<Item>())?;
        let mut fields = Vec::with_capacity(row.len() + 1);
        fields.push(Item::Word(mask));
        for (index, (col, value)) in table.columns.iter().zip(row).enumerate() {
            if !present(mask, index, col) {
                continue;
            }
            let ty = col.col_type.as_bytes()[0];
            let value = cell(col, value)?;
            if value == Cell::Null && ty.is_ascii_lowercase() {
                return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
            }
            let field = match (ty.to_ascii_lowercase(), value) {
                (b'i', Cell::Null) if col.col_type.ends_with('4') => Item::Long(0),
                (b'i' | b'v', Cell::Null) => Item::Word(0),
                (b's' | b'l', Cell::Null) => Item::String(0),
                (b's' | b'l', Cell::Text(text)) => self.string(&text)?,
                (b'i', Cell::Number(n)) if col.col_type.ends_with('4') && n != MSI_NULL_INTEGER => {
                    Item::Long(n as u32 ^ 0x8000_0000)
                }
                (b'i', Cell::Number(n)) if col.col_type.ends_with('2') && (-32767..=32767).contains(&n) => {
                    Item::Word(n as u16 ^ 0x8000)
                }
                (b'v', Cell::Stream(bytes)) => {
                    let name = object_name(&table.name, &primary(&table.columns, row)?)?;
                    if self.objects.insert(name, bytes).is_some() {
                        return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
                    }
                    charge(&mut self.budget, bytes.len())?;
                    Item::Word(1)
                }
                _ => return Err(ERROR_INSTALL_TRANSFORM_FAILURE),
            };
            fields.push(field);
        }
        self.rows.entry(&table.name).or_default().extend(fields);
        Ok(())
    }

    fn compare(&mut self, table: &'a MsiTable, previous: Option<&'a MsiTable>) -> ApiResult {
        if !physical_table(&table.name)
            || !(1..=255).contains(&table.columns.len())
            || table
                .columns
                .iter()
                .any(|c| !valid_name(&c.name) || column_flags(c).is_none())
        {
            return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
        }
        let new_rows = index_rows(table)?;
        let mut old_rows = HashMap::new();
        let full = ((table.columns.len() as u16) << 8) | 1;
        if let Some(old) = previous {
            check_schema(old, table, SchemaCheck::Transform)?;
            for (i, col) in table.columns.iter().enumerate().skip(old.columns.len()) {
                self.column(table, Some((i + 1) as u16), col)?;
            }
            old_rows = index_rows(old)?;
            for row in &old.rows {
                if !new_rows.contains_key(&key(&old.columns, row)?) {
                    self.row(old, row, 0)?;
                }
            }
        } else {
            self.table(&table.name, true)?;
            for col in &table.columns {
                self.column(table, None, col)?;
            }
        }
        for row in &table.rows {
            let Some(old) = old_rows.get(&key(&table.columns, row)?) else {
                self.row(table, row, full)?;
                continue;
            };
            let mut mask = 0;
            for (i, col) in table.columns.iter().enumerate() {
                if col.is_key {
                    continue;
                }
                let previous = old.get(i).unwrap_or(&FieldVal::Null);
                let next = cell(col, &row[i])?;
                if cell(col, previous)? == next {
                    continue;
                }
                if !(1..16).contains(&i) {
                    // No bit exists for this field. Use a complete delete
                    // and insert pair so the changed column isn't lost.
                    self.row(table, row, 0)?;
                    mask = full;
                    break;
                }
                mask |= 1u16 << i;
            }
            if mask != 0 {
                self.row(table, row, mask)?;
            }
        }
        Ok(())
    }

    fn between(changed: &'a Snapshot<'_>, reference: &'a Snapshot<'_>) -> ApiResult<Self> {
        if !unique_objects(changed.tables.values().map(Cow::as_ref)) {
            return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
        }
        let mut delta = Self {
            strings: StringPool::new(changed.db.codepage),
            tables: Vec::new(),
            columns: Vec::new(),
            rows: BTreeMap::new(),
            objects: BTreeMap::new(),
            budget: IMPORT_BUDGET,
        };
        for old in reference.tables.values() {
            if !changed.tables.contains_key(old.name.as_str()) {
                if changed.db.find_table_key(&old.name).is_some() {
                    return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                }
                delta.table(&old.name, false)?;
            }
        }
        for table in changed.tables.values() {
            let old = reference.tables.get(table.name.as_str()).map(Cow::as_ref);
            delta.compare(table, old)?;
        }
        if delta.tables.is_empty() && delta.columns.is_empty() && delta.rows.is_empty() {
            return Err(InstallerError::message(
                ERROR_NO_DATA,
                2223,
                [database_name(reference.db)],
            ));
        }
        Ok(delta)
    }

    fn encode(mut self) -> MsiResult<Vec<u8>> {
        let mut file = compound::create(TRANSFORM).ok_or(ERROR_FUNCTION_FAILED)?;
        let width = self.strings.width();
        let (pool, data) = self
            .strings
            .into_streams()
            .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
        for (name, bytes) in [("_StringPool", pool), ("_StringData", data)] {
            let encoded = stream_id(name, true)?;
            file.create_new_stream(encoded)
                .and_then(|mut s| s.write_all(&bytes))
                .map_err(|_| ERROR_FUNCTION_FAILED)?;
        }
        if !self.tables.is_empty() {
            self.rows.insert("_Tables", self.tables);
        }
        if !self.columns.is_empty() {
            self.rows.insert("_Columns", self.columns);
        }
        for (name, items) in self.rows {
            let mut stream = file
                .create_new_stream(stream_id(name, true)?)
                .map_err(|_| ERROR_FUNCTION_FAILED)?;
            for field in items {
                field
                    .write(&mut stream, width)
                    .map_err(|_| ERROR_FUNCTION_FAILED)?;
            }
        }
        for (name, bytes) in self.objects {
            file.create_new_stream(stream_id(&name, false)?)
                .and_then(|mut s| s.write_all(bytes))
                .map_err(|_| ERROR_FUNCTION_FAILED)?;
        }
        file.flush().map_err(|_| ERROR_FUNCTION_FAILED)?;
        Ok(file.into_inner().into_inner())
    }
}

fn stream_id(name: &str, table: bool) -> MsiResult<String> {
    if name.contains(['\0', '/', '\\', ':', '!']) {
        return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
    }
    compound::encode(name, table).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)
}

fn generate(
    changed: MSIHANDLE,
    reference: MSIHANDLE,
    filename: Option<String>,
    reserved1: i32,
    reserved2: i32,
) -> ApiResult {
    let db = database(changed)?;
    let old = database(reference)?;
    if reserved1 != 0 || reserved2 != 0 || filename.as_deref() == Some("") {
        return Err(ERROR_INVALID_PARAMETER.into());
    }
    if Arc::ptr_eq(&db, &old) {
        return Err(InstallerError::message(ERROR_NO_DATA, 2223, []));
    }
    // Snapshot the reference instead of nesting two handle locks. All file
    // operations happen after the changed database lock has been released.
    let old = old.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let (bytes, source, filename) = {
        let db = db.lock().unwrap_or_else(|e| e.into_inner());
        let current = Snapshot::new(&db);
        let original = Snapshot::new(&old);
        let delta = Delta::between(&current, &original).map_err(|mut failure| {
            if let Some(slot @ FieldVal::Null) = failure.record.fields.get_mut(2) {
                *slot = database_name(&old);
            }
            failure
        })?;
        let Some(filename) = filename else {
            return Ok(());
        };
        (delta.encode()?, db.path.clone(), filename)
    };
    let dest = location(&filename, true)?;
    publish(&dest, &bytes, [&source, &old.path]).map_err(Into::into)
}

pub unsafe extern "win64" fn MsiDatabaseGenerateTransformA(
    db: MSIHANDLE,
    reference: MSIHANDLE,
    file: LPCSTR,
    reserved1: i32,
    reserved2: i32,
) -> u32 {
    status(|| generate(db, reference, input_a(file)?, reserved1, reserved2))
}

pub unsafe extern "win64" fn MsiDatabaseGenerateTransformW(
    db: MSIHANDLE,
    reference: MSIHANDLE,
    file: LPCWSTR,
    reserved1: i32,
    reserved2: i32,
) -> u32 {
    status(|| generate(db, reference, input_w(file)?, reserved1, reserved2))
}

#[cfg(test)]
pub(super) fn test_delta(base: &MsiDatabase, changed: &MsiDatabase) -> Vec<u8> {
    Delta::between(&Snapshot::new(changed), &Snapshot::new(base))
        .unwrap()
        .encode()
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{odd_wide, Db, TestDir};
    use super::*;
    use std::fs;
    use std::ptr::null;

    #[test]
    fn generated_file_round_trips_schema_rows_blobs_and_key_order() {
        let dir = TestDir::new();
        let base = Db::new(false);
        let changed = Db::new(false);
        assert_eq!(
            dir.import(
                base.0,
                b"ID\tSeq\tText\ns12\ti2\tS0\nList\tID\tSeq\nA\t1\told\nA\t2\tdelete\nB\t1\tstay\n"
            ),
            ERROR_SUCCESS
        );
        assert_eq!(dir.import(base.0, b"ID\ni4\nRemoved\tID\n7\n"), ERROR_SUCCESS);
        assert_eq!(dir.import(changed.0,
            b"ID\tSeq\tText\tSize\ns12\ti2\tS0\tI4\nList\tID\tSeq\nB\t1\tstay\t\nA\t1\tnew\t-32768\nA\t3\t\t2147483647\n"), ERROR_SUCCESS);
        fs::create_dir(dir.root.join("Binary")).unwrap();
        let payload = vec![0x5au8; 5809];
        fs::write(dir.root.join("Binary/image.ibd"), &payload).unwrap();
        assert_eq!(
            dir.import(changed.0, b"Name\tData\ns72\tV0\nBinary\tName\nIcon\timage.ibd\n"),
            ERROR_SUCCESS
        );
        let filename = format!("{}\\differences.mst", dir.folder.trim_end_matches('\0'));
        let wide = odd_wide(&filename);
        let filename = format!("{filename}\0");
        let dest = dir.root.join("differences.mst");
        let original = base.snapshot().serialize();
        let target = changed.snapshot().serialize();
        unsafe {
            assert_eq!(
                MsiDatabaseGenerateTransformA(changed.0, base.0, null(), 0, 0),
                ERROR_SUCCESS
            );
            assert!(!dest.exists());
            assert_eq!(
                MsiDatabaseGenerateTransformW(changed.0, base.0, wide.as_ptr().add(1).cast(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(base.snapshot().serialize(), original);
            assert_eq!(changed.snapshot().serialize(), target);
            let data = fs::read(&dest).unwrap();
            let storage = Storage::open(&data).unwrap();
            assert_eq!(storage.clsid(), TRANSFORM);
            assert!(storage.stream("\u{5}SummaryInformation", false).is_none());
            assert_eq!(storage.stream("Binary.Icon", false).unwrap(), payload);
            let rows = storage.stream("List", true).unwrap();
            assert_eq!(&rows[..2], &[0, 0]); // delete (A,2)
            assert_eq!(&rows[4..8], &[2, 0x80, 12, 0]); // update columns 3 and 4
            assert_eq!(&rows[14..20], &[0, 0x80, 0xff, 0x7f, 1, 4]); // -32768, then insert
            assert_eq!(
                MsiDatabaseApplyTransformA(base.0, filename.as_ptr(), 0),
                ERROR_SUCCESS
            );
            let state = base.snapshot();
            assert!(!state.tables.contains_key("Removed"));
            assert_eq!(state.tables["List"].rows[0][3], FieldVal::Int(-32768));
            assert_eq!(state.tables["List"].rows[2][3], FieldVal::Int(i32::MAX));
            assert_eq!(
                state.tables["Binary"].rows[0][1],
                FieldVal::Stream {
                    data: payload,
                    pos: 0
                }
            );
            // Equal despite differing physical record order. Identical
            // databases leave an existing transform file untouched.
            assert_eq!(
                MsiDatabaseGenerateTransformA(changed.0, base.0, filename.as_ptr(), 0, 0),
                ERROR_NO_DATA
            );
            assert_eq!(fs::read(&dest).unwrap(), data);
            assert_eq!(
                MsiDatabaseGenerateTransformW(base.0, changed.0, null(), 0, 0),
                ERROR_NO_DATA
            );
        }
    }

    #[test]
    fn non_key_first_and_seventeenth_fields_use_complete_row_replacement() {
        let dir = TestDir::new();
        let base = Db::new(false);
        let changed = Db::new(false);
        let names = (0..17).map(|i| format!("Col{i}")).collect::<Vec<_>>().join("\t");
        let types = vec!["i2"; 17].join("\t");
        let header = format!("{names}\n{types}\nWide\tCol1\n");
        let row = |first: i32, key: i32, last: i32| {
            format!("{first}\t{key}\t{}\t{last}\n", vec!["5"; 14].join("\t"))
        };
        let original = format!("{header}{}{}", row(10, 1, 20), row(30, 2, 40));
        let updated = format!("{header}{}{}", row(11, 1, 20), row(30, 2, 41));
        assert_eq!(dir.import(base.0, original.as_bytes()), ERROR_SUCCESS);
        assert_eq!(dir.import(changed.0, updated.as_bytes()), ERROR_SUCCESS);
        let bytes = test_delta(&base.snapshot(), &changed.snapshot());
        let storage = Storage::open(&bytes).unwrap();
        let records = storage.stream("Wide", true).unwrap();
        assert_eq!(records.len(), 80);
        assert_eq!(&records[..6], &[0, 0, 1, 0x80, 1, 17]);
        assert_eq!(&records[40..46], &[0, 0, 2, 0x80, 1, 17]);
        let mut roundtrip = base.snapshot();
        apply_transform(&mut roundtrip, &storage, 0).unwrap();
        assert_eq!(
            roundtrip.tables["Wide"].rows,
            changed.snapshot().tables["Wide"].rows
        );
    }

    #[test]
    fn generate_rejects_invalid_inputs_schema_changes_and_source_overwrite() {
        let dir = TestDir::new();
        let base = Db::new(false);
        let changed = Db::new(false);
        let dest = dir.root.join("protected.msi");
        let name = format!("{}\\protected.msi\0", dir.folder.trim_end_matches('\0'));
        fs::write(&dest, b"original database").unwrap();
        assert_eq!(
            dir.import(changed.0, b"ID\tName\ni2\tS0\nList\tID\n1\tA\n"),
            ERROR_SUCCESS
        );
        unsafe {
            assert_eq!(
                MsiDatabaseGenerateTransformA(base.0, 0, null(), 0, 0),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(
                MsiDatabaseGenerateTransformW(base.0, base.0, null(), 0, 0),
                ERROR_NO_DATA
            );
            for (a, b) in [(0, 1), (-1, 0)] {
                assert_eq!(
                    MsiDatabaseGenerateTransformA(changed.0, base.0, null(), a, b),
                    ERROR_INVALID_PARAMETER
                );
            }
            for id in [changed.0, base.0] {
                database(id).unwrap().lock().unwrap().path = Some(dest.clone());
                assert_eq!(
                    MsiDatabaseGenerateTransformA(changed.0, base.0, name.as_ptr(), 0, 0),
                    ERROR_FUNCTION_FAILED
                );
                database(id).unwrap().lock().unwrap().path = None;
            }
            assert_eq!(
                dir.import(base.0, b"ID\tOther\ni2\tS0\nList\tID\n1\tB\n"),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiDatabaseGenerateTransformA(changed.0, base.0, name.as_ptr(), 0, 0),
                ERROR_INSTALL_TRANSFORM_FAILURE
            );
        }
        assert_eq!(fs::read(dest).unwrap(), b"original database");
    }
}
