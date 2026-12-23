// SPDX-License-Identifier: LGPL-2.1-or-later
// MST record interpretation adapted from Wine 12.0-rc2
// dlls/msi/{msiquery.c,table.c,tests/db.c}.
// Copyright 2002-2005 Mike McCormack for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Windows Installer transforms. Parse metadata before row changes. Copy only
//! touched tables and publish them together after validating the entire MST.

mod generate;
mod summary;
pub use generate::{MsiDatabaseGenerateTransformA, MsiDatabaseGenerateTransformW};
pub use summary::{MsiCreateTransformSummaryInfoA, MsiCreateTransformSummaryInfoW};

use super::super::compound::{self, Storage, Strings};
use super::super::storage::Location;
use super::*;

const TRANSFORM: [u8; 16] = guid("000c1082-0000-0000-c000-000000000046").to_bytes();
const VIEW_TABLE: &str = "_TransformView";
pub(super) const ERROR_INSTALL_TRANSFORM_FAILURE: u32 = 1624;

const ADD_EXISTING_ROW: i32 = 1;
const DELETE_MISSING_ROW: i32 = 2;
const ADD_EXISTING_TABLE: i32 = 4;
const DELETE_MISSING_TABLE: i32 = 8;
const UPDATE_MISSING_ROW: i32 = 16;
const CHANGE_CODEPAGE: i32 = 32;
const VIEW: i32 = 0x100;
const SUPPRESS: i32 = ADD_EXISTING_ROW
    | DELETE_MISSING_ROW
    | ADD_EXISTING_TABLE
    | DELETE_MISSING_TABLE
    | UPDATE_MISSING_ROW
    | CHANGE_CODEPAGE;

fn location(filename: &str, write: bool) -> MsiResult<Location> {
    // GenerateTransform and CreateTransformSummaryInfo take file paths.
    // Only an input to ApplyTransform can name an embedded transform.
    if filename.is_empty() || filename.starts_with(':') {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Location::open(filename, write).ok_or(ERROR_FUNCTION_FAILED)
}

// Do not replace either input database, including through a second spelling
// of a case-insensitive path. Location::replace also checks link count and
// opened descriptor identity before publishing a fully written file.
fn publish(dest: &Location, bytes: &[u8], inputs: [&Option<PathBuf>; 2]) -> MsiResult<()> {
    let previous = dest.host.symlink_metadata().ok();
    for input in inputs.into_iter().flatten() {
        if input == &dest.host {
            return Err(ERROR_FUNCTION_FAILED);
        }
        if let (Some(old), Ok(db)) = (&previous, input.metadata()) {
            if (old.dev(), old.ino()) == (db.dev(), db.ino()) {
                return Err(ERROR_FUNCTION_FAILED);
            }
        }
    }
    dest.replace(bytes).ok_or(ERROR_FUNCTION_FAILED)
}

fn charge(budget: &mut usize, count: usize) -> MsiResult<()> {
    *budget = budget.checked_sub(count).ok_or(ERROR_OUTOFMEMORY)?;
    Ok(())
}

// Stream records use unsigned little-endian integers of three different
// widths. A malformed short read invalidates the entire transform.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn read(&mut self, width: usize) -> MsiResult<u32> {
        let mut buf = [0; 4];
        let bytes = self.0.get(..width).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
        buf[..width].copy_from_slice(bytes);
        self.0 = &self.0[width..];
        Ok(u32::from_le_bytes(buf))
    }

    fn word(&mut self) -> MsiResult<u16> {
        Ok(self.read(2)? as u16)
    }

    fn identifier<'a>(&mut self, strings: &'a Strings) -> MsiResult<&'a str> {
        strings
            .get(self.read(strings.width)?)
            .filter(|s| valid_name(s))
            .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)
    }
}

// The standard Property table has exactly two string columns. Read only
// its four identity fields when a patch's metadata is being inspected, so
// unrelated SQL tables and binary payloads need not be materialized.
pub(super) fn identity_edits<'a>(
    strings: &'a Strings,
    data: &[u8],
) -> MsiResult<HashMap<&'a str, Option<&'a str>>> {
    let mut reader = Reader(data);
    let mut result = HashMap::new();
    while !reader.0.is_empty() {
        let mask = reader.word()?;
        let key = reader.identifier(strings)?;
        let value = match mask {
            0 => None,
            2 | 0x0201 => {
                let id = reader.read(strings.width)?;
                if id == 0 {
                    None
                } else {
                    Some(strings.get(id).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?)
                }
            }
            _ => return Err(ERROR_INSTALL_TRANSFORM_FAILURE),
        };
        if matches!(
            key,
            "ProductCode" | "ProductVersion" | "ProductLanguage" | "UpgradeCode"
        ) {
            result.insert(key, value);
        }
    }
    Ok(result)
}

type Tables<'a> = BTreeMap<String, Cow<'a, MsiTable>>;

struct Preview {
    table: MsiTable,
    keys: HashMap<(String, String, Option<String>), usize>,
}

impl Preview {
    fn new(db: &MsiDatabase) -> MsiResult<Self> {
        let mut table = MsiTable {
            name: VIEW_TABLE.to_owned(),
            persistent: false,
            columns: ["Table", "Column", "Row", "Data", "Current"]
                .into_iter()
                .enumerate()
                .map(|(i, name)| MsiColumn {
                    name: name.to_owned(),
                    col_type: if i < 2 { "g0" } else { "G0" }.to_owned(),
                    is_key: i < 3,
                })
                .collect(),
            rows: Vec::new(),
        };
        let mut keys = HashMap::new();
        if let Some(name) = db.find_table_key(VIEW_TABLE) {
            let prior = &db.tables[&name];
            if prior.persistent || name != VIEW_TABLE {
                return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
            }
            for (index, row) in prior.rows.iter().enumerate() {
                let [FieldVal::Str(t), FieldVal::Str(c), key, _, _] = row.as_slice() else {
                    return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
                };
                let key = match key {
                    FieldVal::Null => None,
                    FieldVal::Str(s) => Some(s.clone()),
                    _ => return Err(ERROR_INSTALL_TRANSFORM_FAILURE),
                };
                keys.insert((t.clone(), c.clone(), key), index);
            }
            table.rows.clone_from(&prior.rows);
        }
        Ok(Self { table, keys })
    }

    fn record(
        &mut self,
        table: &str,
        column: &str,
        row: Option<&str>,
        data: Option<String>,
        current: Option<String>,
        budget: &mut usize,
    ) -> MsiResult<()> {
        let cost = table.len() + column.len() + row.map_or(0, str::len);
        charge(
            budget,
            384 + cost * 2 + data.as_ref().map_or(0, String::len) + current.as_ref().map_or(0, String::len),
        )?;
        let key = (table.to_owned(), column.to_owned(), row.map(str::to_owned));
        let value = |s: Option<String>| s.map_or(FieldVal::Null, FieldVal::Str);
        if let Some(&existing) = self.keys.get(&key) {
            // Cumulative previews retain the original Current value.
            self.table.rows[existing][3] = value(data);
        } else {
            self.keys.insert(key.clone(), self.table.rows.len());
            self.table.rows.push(vec![
                FieldVal::Str(key.0),
                FieldVal::Str(key.1),
                value(key.2),
                value(data),
                value(current),
            ]);
        }
        Ok(())
    }
}

struct Changes<'a, 'file> {
    storage: &'a Storage<'file>,
    strings: Strings,
    flags: i32,
    preview: Option<Preview>,
    budget: usize,
}

impl Changes<'_, '_> {
    fn check(&self, flag: i32, table: &str) -> ApiResult {
        if self.flags & flag == 0 {
            // MSI messages 2250 through 2254 correspond to the five
            // row/table suppression bits, in increasing bit order.
            let id = 2250 + flag.trailing_zeros() as i32;
            return Err(InstallerError::table(ERROR_INSTALL_TRANSFORM_FAILURE, id, table));
        }
        Ok(())
    }

    fn schema(&mut self, tables: &mut Tables<'_>) -> ApiResult {
        // New-table column numbers are normally zero on disk. Number them
        // in stream order while preserving explicit appended-column numbers.
        let mut added = HashMap::<String, usize>::new();
        let mut dropped = HashSet::new();
        if self.storage.has_stream("_Tables", true) {
            let bytes = self
                .storage
                .stream("_Tables", true)
                .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
            let mut reader = Reader(&bytes);
            while !reader.0.is_empty() {
                let mask = reader.word()?;
                let name = reader.identifier(&self.strings)?;
                if !data_table(name) {
                    return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                }
                charge(&mut self.budget, 256 + 3 * name.len())?;
                let key = name.to_ascii_uppercase();
                let action = match mask {
                    0 => {
                        if tables.get(&key).is_some_and(|t| !t.persistent) {
                            return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                        }
                        if tables.remove(&key).is_none() {
                            self.check(DELETE_MISSING_TABLE, name)?;
                        }
                        dropped.insert(key);
                        "DROP"
                    }
                    0x0101 => {
                        if !physical_table(name)
                            || dropped.contains(&key)
                            || added.insert(key.clone(), 0).is_some()
                        {
                            return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                        }
                        if let Some(existing) = tables.get(&key) {
                            self.check(ADD_EXISTING_TABLE, name)?;
                            if !existing.persistent {
                                return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                            }
                        } else {
                            tables.insert(
                                key,
                                Cow::Owned(MsiTable {
                                    name: name.to_owned(),
                                    columns: Vec::new(),
                                    rows: Vec::new(),
                                    persistent: true,
                                }),
                            );
                        }
                        "CREATE"
                    }
                    _ => return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into()),
                };
                if let Some(view) = &mut self.preview {
                    view.record(name, action, None, None, None, &mut self.budget)?;
                }
            }
        }
        if self.storage.has_stream("_Columns", true) {
            let bytes = self
                .storage
                .stream("_Columns", true)
                .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
            let mut reader = Reader(&bytes);
            while !reader.0.is_empty() {
                if reader.word()? != 0x0401 {
                    return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                }
                let name = reader.identifier(&self.strings)?;
                let raw = reader.word()?;
                let field = reader.identifier(&self.strings)?;
                let bits = reader.word()? ^ 0x8000;
                if !data_table(name) || bits & 0xc000 != 0 {
                    return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                }
                charge(&mut self.budget, 128 + name.len() + field.len())?;
                let key = name.to_ascii_uppercase();
                let table = tables
                    .get_mut(&key)
                    .filter(|t| t.persistent)
                    .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?
                    .to_mut();
                let column = compound::column(field, bits).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
                let index = if raw == 0 { 0 } else { usize::from(raw ^ 0x8000) };
                let width = persistent_width(table);
                let position = if let Some(next) = added.get_mut(&key) {
                    *next += 1;
                    if index != 0 && index != *next {
                        return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                    }
                    *next
                } else {
                    if index != width + 1 || column.is_key {
                        return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                    }
                    index
                };
                if position > 255 || (column.is_key && column.col_type.starts_with(['v', 'V'])) {
                    return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                }
                if let Some(existing) = table.columns[..width].get(position - 1) {
                    if existing.name != column.name
                        || existing.col_type != column.col_type
                        || existing.is_key != column.is_key
                    {
                        return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                    }
                } else {
                    if position != width + 1 || table.columns.len() == 255 || table.col_index(field).is_some()
                    {
                        return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                    }
                    charge(
                        &mut self.budget,
                        table.rows.len() * std::mem::size_of::<FieldVal>(),
                    )?;
                    // A permanent addition goes before any session-only
                    // columns so their values remain attached to each row.
                    table.columns.insert(width, column);
                    for row in &mut table.rows {
                        row.insert(width, FieldVal::Null);
                    }
                }
                if let Some(view) = &mut self.preview {
                    view.record(
                        name,
                        field,
                        None,
                        Some(bits.to_string()),
                        Some(position.to_string()),
                        &mut self.budget,
                    )?;
                }
            }
        }
        for name in added.keys() {
            if !tables
                .get(name)
                .is_some_and(|t| t.columns.iter().any(|c| c.is_key))
            {
                return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
            }
        }
        Ok(())
    }

    fn decode_row(
        &mut self,
        table: &MsiTable,
        reader: &mut Reader<'_>,
        mask: u16,
    ) -> MsiResult<Vec<FieldVal>> {
        let count = persistent_width(table);
        let continuous = mask & 1 != 0;
        let prefix = usize::from(mask >> 8);
        if (continuous && (mask & 0xff != 1 || prefix == 0 || prefix > count))
            || (!continuous && count < 16 && (mask >> count) != 0)
        {
            return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
        }
        charge(
            &mut self.budget,
            96 + table.columns.len() * std::mem::size_of::<FieldVal>(),
        )?;
        let mut row = vec![FieldVal::Null; table.columns.len()];
        let mut object = None;
        for (i, col) in table.columns[..count].iter().enumerate() {
            if !present(mask, i, col) {
                if col.is_key {
                    return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
                }
                continue;
            }
            let kind = col
                .col_type
                .as_bytes()
                .first()
                .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
            row[i] = match kind.to_ascii_lowercase() {
                b'i' if col.col_type.ends_with('2') => match reader.word()? {
                    0 => FieldVal::Null,
                    n => FieldVal::Int(i32::from(n) - 0x8000),
                },
                b'i' if col.col_type.ends_with('4') => match reader.read(4)? {
                    0 => FieldVal::Null,
                    n => FieldVal::Int((n ^ 0x8000_0000) as i32),
                },
                b's' | b'l' => match reader.read(self.strings.width)? {
                    0 => FieldVal::Null,
                    id => {
                        let s = self.strings.get(id).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
                        charge(&mut self.budget, s.len())?;
                        FieldVal::Str(s.to_owned())
                    }
                },
                b'v' if !col.is_key => {
                    if object
                        .replace((i, reader.word()?, kind.is_ascii_uppercase()))
                        .is_some()
                    {
                        return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
                    }
                    continue;
                }
                _ => return Err(ERROR_INSTALL_TRANSFORM_FAILURE),
            };
            if row[i] == FieldVal::Null && kind.is_ascii_lowercase() {
                return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
            }
        }
        if let Some((i, id, nullable)) = object {
            // The transform word is not a stream identifier. As in Wine
            // table.c, look up a selected OBJECT by table and primary keys,
            // which can themselves occur after the object column.
            let name = compound::stream_name(&table.name, &table.columns, &row);
            if let Some((name, size)) = name
                .as_deref()
                .and_then(|n| Some((n, self.storage.object_size(n)?)))
            {
                charge(&mut self.budget, size)?;
                let data = self
                    .storage
                    .stream(name, false)
                    .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
                row[i] = FieldVal::Stream { data, pos: 0 };
            } else if id != 0 || !nullable {
                return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
            }
        }
        Ok(row)
    }

    fn rows(&mut self, table: &mut MsiTable, bytes: &[u8]) -> ApiResult {
        if !table.persistent
            || !(1..=255).contains(&table.columns.len())
            || !table.columns.iter().any(|c| c.is_key)
        {
            return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
        }
        let mut index = HashMap::new();
        for (i, row) in table.rows.iter().enumerate() {
            let key = primary(&table.columns, row)?;
            if index.insert(key, i).is_some() {
                return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
            }
        }
        let mut reader = Reader(bytes);
        while !reader.0.is_empty() {
            let mask = reader.word()?;
            let row = self.decode_row(table, &mut reader, mask)?;
            let key = primary(&table.columns, &row)?;
            let existing = index.get(&key).copied();
            match (mask, existing) {
                (0, None) => self.check(DELETE_MISSING_ROW, &table.name)?,
                (n, Some(_)) if n & 1 != 0 => self.check(ADD_EXISTING_ROW, &table.name)?,
                (n, None) if n & 1 == 0 => self.check(UPDATE_MISSING_ROW, &table.name)?,
                _ => {}
            }
            if let Some(view) = &mut self.preview {
                let current = existing.map(|i| table.rows[i].as_slice());
                preview_row(view, table, &key, mask, &row, current, &mut self.budget)?;
            }
            if mask == 0 {
                if let Some(i) = existing {
                    // Preserve indices of later entries until this stream is done.
                    table.rows[i].clear();
                    index.remove(&key);
                }
            } else if let Some(i) = existing {
                for (j, field) in row.into_iter().enumerate() {
                    if !table.columns[j].is_key && present(mask, j, &table.columns[j]) {
                        table.rows[i][j] = field;
                    }
                }
            } else {
                if table.columns.iter().zip(&row).any(|(col, field)| {
                    *field == FieldVal::Null
                        && col
                            .col_type
                            .as_bytes()
                            .first()
                            .is_some_and(u8::is_ascii_lowercase)
                }) {
                    return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
                }
                index.insert(key, table.rows.len());
                table.rows.push(row);
            }
        }
        table.rows.retain(|row| !row.is_empty());
        Ok(())
    }
}

// A set low bit is a contiguous prefix count in the high byte. Otherwise
// the mask selects non-key fields, and every key is present even on delete.
fn present(mask: u16, index: usize, col: &MsiColumn) -> bool {
    if mask & 1 != 0 {
        index < usize::from(mask >> 8)
    } else {
        col.is_key || (index < 16 && mask & (1u16 << index) != 0)
    }
}

type Primary = Vec<Option<String>>;

fn primary(columns: &[MsiColumn], row: &[FieldVal]) -> MsiResult<Primary> {
    key(columns, row)?
        .into_iter()
        .map(|value| match value {
            Cell::Null => Ok(None),
            Cell::Number(n) => Ok(Some(n.to_string())),
            Cell::Text(s) => Ok(Some(s.into_owned())),
            Cell::Stream(_) => Err(ERROR_INSTALL_TRANSFORM_FAILURE),
        })
        .collect()
}

fn object_name(table: &str, key: &Primary) -> MsiResult<String> {
    let mut name = table.to_owned();
    for part in key {
        name.push('.');
        name.push_str(part.as_deref().ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?);
        if name.len() > 31 * 4 {
            return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
        }
    }
    Ok(name)
}

fn preview_row(
    view: &mut Preview,
    table: &MsiTable,
    key: &Primary,
    mask: u16,
    row: &[FieldVal],
    current: Option<&[FieldVal]>,
    budget: &mut usize,
) -> MsiResult<()> {
    let id = key
        .iter()
        .map(|s| s.as_deref().unwrap_or(" "))
        .collect::<Vec<_>>()
        .join("\t");
    let name = &table.name;
    if mask == 0 || mask & 1 != 0 {
        let action = if mask == 0 { "DELETE" } else { "INSERT" };
        view.record(name, action, Some(&id), None, None, budget)?;
    }
    let text = |field: &FieldVal| -> MsiResult<Option<String>> {
        match field {
            FieldVal::Null => Ok(None),
            FieldVal::Stream { .. } => object_name(name, key).map(Some),
            FieldVal::Str(s) => Ok(Some(s.clone())),
            FieldVal::Int(n) => Ok(Some(n.to_string())),
        }
    };
    for (i, col) in table.columns.iter().enumerate() {
        if !col.is_key && present(mask, i, col) {
            let old = match current {
                Some(prev) => text(&prev[i])?,
                None => None,
            };
            view.record(name, &col.name, Some(&id), text(&row[i])?, old, budget)?;
        }
    }
    Ok(())
}

fn apply_transform(db: &mut MsiDatabase, storage: &Storage<'_>, flags: i32) -> ApiResult {
    if storage.clsid() != TRANSFORM {
        return Err(ERROR_FUNCTION_FAILED.into());
    }
    if db.read_only && flags & VIEW == 0 {
        return Err(ERROR_ACCESS_DENIED.into());
    }
    let strings = Strings::load(storage).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
    let mut changes = Changes {
        storage,
        strings,
        flags,
        preview: if flags & VIEW == 0 {
            None
        } else {
            Some(Preview::new(db)?)
        },
        budget: IMPORT_BUDGET,
    };
    let cp = changes.strings.codepage;
    if cp != 0 && db.codepage != 0 && cp != db.codepage && flags & CHANGE_CODEPAGE == 0 {
        return Err(InstallerError::message(
            ERROR_INSTALL_TRANSFORM_FAILURE,
            2222,
            [
                FieldVal::Null,
                FieldVal::Int(cp as i32),
                FieldVal::Int(db.codepage as i32),
            ],
        ));
    }
    let mut tables = db
        .tables
        .iter()
        .map(|(name, table)| (name.to_ascii_uppercase(), Cow::Borrowed(table)))
        .collect::<Tables<'_>>();
    if tables.len() != db.tables.len() {
        return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
    }
    changes.schema(&mut tables)?;
    for name in storage.tables() {
        if matches!(name, "_Tables" | "_Columns" | "_StringPool" | "_StringData") {
            continue;
        }
        if !data_table(name) {
            return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
        }
        let table = tables
            .get_mut(&name.to_ascii_uppercase())
            .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
        let bytes = storage
            .stream(name, true)
            .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
        changes.rows(table.to_mut(), &bytes)?;
    }
    if tables
        .values()
        .any(|t| matches!(t, Cow::Owned(table) if catalog::has_objects(table)))
        && !unique_objects(tables.values().filter(|t| t.persistent).map(Cow::as_ref))
    {
        return Err(ERROR_INSTALL_TRANSFORM_FAILURE.into());
    }
    if let Some(view) = changes.preview {
        db.sql.reset(VIEW_TABLE);
        db.tables.insert(VIEW_TABLE.to_owned(), view.table);
    } else {
        let keep = tables.keys().cloned().collect::<HashSet<_>>();
        let edits = tables
            .into_values()
            .filter_map(|t| match t {
                Cow::Owned(t) => Some(t),
                Cow::Borrowed(_) => None,
            })
            .collect::<Vec<_>>();
        // Publish only after validating the full stream set. A row fetched
        // before a table replacement cannot update its namesake afterwards.
        db.tables.retain(|name, _| {
            let retained = keep.contains(&name.to_ascii_uppercase());
            if !retained {
                db.sql.reset(name);
            }
            retained
        });
        for table in edits {
            if db.tables.contains_key(&table.name) {
                db.sql.replace(&table);
            } else {
                db.sql.reset(&table.name);
            }
            db.tables.insert(table.name.clone(), table);
        }
        if cp != 0 {
            db.codepage = cp;
        }
    }
    Ok(())
}

// Called only on an isolated, writable database image by MSI metadata
// queries. No handle is allocated and nothing is committed or executed.
pub(in crate::misc::msi) fn apply_embedded(db: &mut MsiDatabase, bytes: &[u8], errors: i32) -> MsiResult<()> {
    if errors & !(SUPPRESS | VIEW) != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let storage = Storage::open(bytes).ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
    summary::validate(db, &storage, None).map_err(|e| e.result)?;
    apply_transform(db, &storage, errors).map_err(|e| e.result)
}

fn apply(handle: MSIHANDLE, filename: Option<String>, flags: i32) -> ApiResult {
    let db = database(handle)?;
    if flags & !(SUPPRESS | VIEW) != 0 {
        return Err(ERROR_INVALID_PARAMETER.into());
    }
    let filename = filename.ok_or(ERROR_INVALID_PARAMETER)?;
    let data = if let Some(name) = filename.strip_prefix(':') {
        // Resolve the direct child storage from the package image captured
        // when the handle was opened. Do not re-open a mutable source path.
        let snapshot = db.lock().unwrap_or_else(|e| e.into_inner()).image.clone();
        let bytes = snapshot
            .as_ref()
            .and_then(|image| image.bytes())
            .ok_or(ERROR_INSTALL_TRANSFORM_FAILURE)?;
        super::super::registration::filelist::stored_transform(bytes, name, compound::DATABASE)
            .map_err(|_| ERROR_INSTALL_TRANSFORM_FAILURE)?
    } else {
        let source = location(&filename, false)?;
        source.bytes().map_err(|code| {
            if code == ERROR_OPEN_FAILED {
                ERROR_FUNCTION_FAILED
            } else {
                code
            }
        })?
    };
    let storage = Storage::open(&data).ok_or(ERROR_FUNCTION_FAILED)?;
    let mut db = db.lock().unwrap_or_else(|e| e.into_inner());
    summary::validate(&db, &storage, Some(&filename))?;
    apply_transform(&mut db, &storage, flags)
}

pub unsafe extern "win64" fn MsiDatabaseApplyTransformA(
    db: MSIHANDLE,
    transform: LPCSTR,
    errors: i32,
) -> u32 {
    status(|| apply(db, input_a(transform)?, errors))
}

pub unsafe extern "win64" fn MsiDatabaseApplyTransformW(
    db: MSIHANDLE,
    transform: LPCWSTR,
    errors: i32,
) -> u32 {
    status(|| apply(db, input_w(transform)?, errors))
}

#[cfg(test)]
pub(in crate::misc::msi) use summary::test_mst;

#[cfg(test)]
mod tests {
    use super::super::tests::{odd_wide, Db, TestDir};
    use super::*;
    use std::fs;
    use std::ptr::null;

    fn words(values: &[u16]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn fixture(cp: u32, strings: &[&str], tables: &[(&str, &[u16])], binary: bool) -> Vec<u8> {
        let mut pool = cp.to_le_bytes().to_vec();
        for s in strings {
            pool.extend(words(&[s.len() as u16, 1]));
        }
        let mut entries = vec![
            ("_StringPool".to_owned(), true, pool),
            ("_StringData".to_owned(), true, strings.concat().into_bytes()),
        ];
        for (name, cells) in tables {
            entries.push((name.to_string(), true, words(cells)));
        }
        if binary {
            entries.push(("Binary.1".to_owned(), false, b"payload".to_vec()));
        }
        compound::tests::fixture(TRANSFORM, entries)
    }

    fn transform_file(dir: &TestDir, bytes: &[u8]) -> String {
        fs::write(dir.root.join("test.mst"), bytes).unwrap();
        format!("{}\\test.mst\0", dir.folder.trim_end_matches('\0'))
    }

    #[test]
    fn embedded_transform_reads_the_opened_cfb_and_rejects_nested_names() {
        let dir = TestDir::new();
        let mut base = MsiDatabase::new(None, false);
        base.set_property("Existing", Some("retained"));
        let package = compound::write::package(&base).unwrap();
        let mut file = ms_cfb::CompoundFile::open(std::io::Cursor::new(package)).unwrap();
        let mst = compound::create(TRANSFORM).unwrap();
        for storage in ["Change", "Nested"] {
            file.create_storage(storage).unwrap();
            file.set_storage_clsid(storage, *mst.root_entry().clsid())
                .unwrap();
        }
        file.create_storage("Nested/Child").unwrap();
        for (name, data) in [
            ("_StringPool", words(&[0, 0, 7, 1, 7, 1])),
            ("_StringData", b"SettingUpdated".to_vec()),
            ("Property", words(&[0x0201, 1, 2])),
        ] {
            for storage in ["Change", "Nested"] {
                let stream = format!("{storage}/{}", compound::encode(name, true).unwrap());
                file.create_new_stream(stream).unwrap().write_all(&data).unwrap();
            }
        }
        file.flush().unwrap();
        let path = dir.root.join("embedded.msi");
        fs::write(&path, file.into_inner().into_inner()).unwrap();
        let name = format!("{}\\embedded.msi\0", dir.folder.trim_end_matches('\0'));
        let embedded = odd_wide(":Change");
        unsafe {
            let mut handle = 0;
            assert_eq!(
                MsiOpenDatabaseA(name.as_ptr(), null(), &mut handle),
                ERROR_SUCCESS
            );
            let readonly = Db(handle);
            assert_eq!(
                MsiOpenDatabaseA(name.as_ptr(), MSIDBOPEN_TRANSACT as LPCSTR, &mut handle),
                ERROR_SUCCESS
            );
            let writable = Db(handle);
            fs::write(&path, b"source replaced after open").unwrap();
            let change = embedded.as_ptr().add(1).cast();
            assert_eq!(
                MsiDatabaseApplyTransformW(readonly.0, change, VIEW),
                ERROR_SUCCESS
            );
            assert!(readonly.snapshot().tables.contains_key(VIEW_TABLE));
            assert_eq!(readonly.snapshot().get_property("Setting"), None);
            assert_eq!(
                MsiDatabaseApplyTransformW(readonly.0, change, 0),
                ERROR_ACCESS_DENIED
            );
            for name in [":", ":missing", ":Change/Property", ":..", "::Change", ":Nested"] {
                let input = format!("{name}\0");
                assert_eq!(
                    MsiDatabaseApplyTransformA(writable.0, input.as_ptr(), 0),
                    ERROR_INSTALL_TRANSFORM_FAILURE
                );
                assert_eq!(writable.snapshot().get_property("Setting"), None);
            }
            assert_eq!(MsiDatabaseApplyTransformW(writable.0, change, 0), ERROR_SUCCESS);
            assert_eq!(
                writable.snapshot().get_property("Setting").as_deref(),
                Some("Updated")
            );
            assert_eq!(
                writable.snapshot().get_property("Existing").as_deref(),
                Some("retained")
            );
            assert_eq!(
                MsiDatabaseGenerateTransformW(writable.0, readonly.0, change, 0, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(fs::read(path).unwrap(), b"source replaced after open");
        }
    }

    #[test]
    fn physical_msi_catalogs_are_derived_and_excluded_from_diff_and_merge() {
        let dir = TestDir::new();
        let bytes = compound::tests::fixture(
            guid("000c1084-0000-0000-c000-000000000046").to_bytes(),
            vec![
                ("_StringPool".into(), true, words(&[0, 0, 8, 4, 5, 1, 3, 1, 5, 1])),
                ("_StringData".into(), true, b"PropertyValueKeyHello".to_vec()),
                ("_Tables".into(), true, words(&[1])),
                (
                    "_Columns".into(),
                    true,
                    words(&[1, 1, 0x8001, 0x8002, 1, 2, 0xad48, 0x8f00]),
                ),
                ("Property".into(), true, words(&[3, 4])),
            ],
        );
        fs::write(dir.root.join("source.msi"), &bytes).unwrap();
        let name = format!("{}\\source.msi\0", dir.folder.trim_end_matches('\0'));
        let target = Db::new(false);
        unsafe {
            let mut handle = 0;
            assert_eq!(
                MsiOpenDatabaseA(name.as_ptr(), null(), &mut handle),
                ERROR_SUCCESS
            );
            let source = Db(handle);
            assert_eq!(
                MsiDatabaseGenerateTransformA(source.0, target.0, null(), 0, 0),
                ERROR_SUCCESS
            );
            assert_eq!(MsiDatabaseMergeA(target.0, source.0, null()), ERROR_SUCCESS);
            let state = target.snapshot();
            assert_eq!(state.get_property("Key").as_deref(), Some("Hello"));
            assert_eq!(
                MsiDatabaseGenerateTransformA(source.0, target.0, null(), 0, 0),
                232
            );
            assert_eq!(
                MsiDatabaseGenerateTransformW(target.0, source.0, null(), 0, 0),
                232
            );
            assert_eq!(fs::read(dir.root.join("source.msi")).unwrap(), bytes);
        }
    }

    #[test]
    fn typed_transform_previews_append_columns_and_update_rows_atomically() {
        // Hand-authored records exercise the masks and biased column flags in
        // Wine's test_try_transform independently of our transform generator.
        let bytes = fixture(
            0,
            &["Items", "Cost", "Added", "Name", "N", "A", "updated", "DropMe"],
            &[
                ("_Tables", &[0x0101, 3, 0, 8]),
                (
                    "_Columns",
                    &[
                        0x0401, 1, 0x8003, 2, 0x9104, 0x0401, 3, 0, 4, 0xad48, 0x0401, 3, 0, 5, 0x8502,
                    ],
                ),
                ("Items", &[6, 0x8001, 7, 0xfffe, 0x7fff, 0, 0x8003]),
                ("Added", &[0x0201, 6, 0x8007]),
                ("Binary", &[0x0201, 0x8001, 1]),
            ],
            true,
        );
        let dir = TestDir::new();
        let filename = transform_file(&dir, &bytes);
        let wide = odd_wide(filename.trim_end_matches('\0'));
        let db = Db::new(false);
        assert_eq!(
            dir.import(
                db.0,
                b"ID\tTitle\ni2\tS32\nItems\tID\n1\told\n2\tkeep\n3\tdelete\n"
            ),
            ERROR_SUCCESS
        );
        assert_eq!(dir.import(db.0, b"ID\tBody\ni2\tV0\nBinary\tID\n"), ERROR_SUCCESS);
        assert_eq!(dir.import(db.0, b"ID\ni2\nDropMe\tID\n7\n"), ERROR_SUCCESS);
        let before = db.snapshot().serialize();
        for _ in 0..2 {
            assert_eq!(
                unsafe { MsiDatabaseApplyTransformW(db.0, wide.as_ptr().add(1).cast(), VIEW) },
                ERROR_SUCCESS
            );
            let state = db.snapshot();
            assert_eq!(state.serialize(), before);
            let view = &state.tables[VIEW_TABLE];
            assert!(!view.persistent);
            assert_eq!(
                view.columns
                    .iter()
                    .map(|c| c.col_type.as_str())
                    .collect::<Vec<_>>(),
                ["g0", "g0", "G0", "G0", "G0"]
            );
            let rows = view
                .rows
                .iter()
                .map(|r| r.iter().map(|f| scalar(f).unwrap()).collect::<Vec<_>>().join("|"))
                .collect::<HashSet<_>>();
            assert_eq!(rows.len(), 12);
            assert!(rows.contains("Items|Title|1|updated|old"));
            assert!(rows.contains("Items|Cost|1|-2|"));
            assert!(rows.contains("Items|Cost||4356|3"));
            assert!(rows.contains("Items|DELETE|3||"));
            assert!(rows.contains("Binary|Body|1|Binary.1|"));
            assert!(rows.contains("Added|INSERT|A||"));
            assert!(rows.contains("Added|CREATE|||"));
            assert!(rows.contains("DropMe|DROP|||"));
        }
        unsafe {
            let mut query = 0;
            let free = b"ALTER TABLE _TransformView FREE\0";
            assert_eq!(
                MsiDatabaseOpenViewA(db.0, free.as_ptr(), &mut query),
                ERROR_SUCCESS
            );
            assert_eq!(MsiViewExecute(query, 0), ERROR_SUCCESS);
            MsiCloseHandle(query);
            assert_eq!(
                MsiDatabaseApplyTransformA(db.0, filename.as_ptr(), 0),
                ERROR_SUCCESS
            );
        }
        let state = db.snapshot();
        assert!(!state.tables.contains_key(VIEW_TABLE));
        assert!(!state.tables.contains_key("DropMe"));
        let items = &state.tables["Items"];
        assert_eq!(items.rows.len(), 2);
        assert_eq!(
            items.rows[0],
            [
                FieldVal::Int(1),
                FieldVal::Str("updated".into()),
                FieldVal::Int(-2)
            ]
        );
        assert_eq!(items.rows[1][2], FieldVal::Null);
        assert_eq!(
            state.tables["Added"].rows[0],
            [FieldVal::Str("A".into()), FieldVal::Int(7)]
        );
        assert_eq!(
            state.tables["Binary"].rows[0][1],
            FieldVal::Stream {
                data: b"payload".to_vec(),
                pos: 0
            }
        );
    }

    #[test]
    fn transform_looks_up_named_objects_even_with_a_zero_storage_word() {
        let dir = TestDir::new();
        for kind in ["V0", "v0"] {
            let db = Db::new(false);
            let header = format!("ID\tData\ni2\t{kind}\nBinary\tID\n");
            assert_eq!(dir.import(db.0, header.as_bytes()), ERROR_SUCCESS);
            let insert = fixture(0, &[], &[("Binary", &[0x0201, 0x8001, 0])], true);
            let filename = transform_file(&dir, &insert);
            let apply = || unsafe { MsiDatabaseApplyTransformA(db.0, filename.as_ptr(), 0) };
            assert_eq!(apply(), ERROR_SUCCESS);
            let payload = FieldVal::Stream {
                data: b"payload".to_vec(),
                pos: 0,
            };
            assert_eq!(db.snapshot().tables["Binary"].rows[0][1], payload);
            // A zero word without a named stream clears a nullable field.
            let clear = fixture(0, &[], &[("Binary", &[2, 0x8001, 0])], false);
            transform_file(&dir, &clear);
            if kind == "V0" {
                assert_eq!(apply(), ERROR_SUCCESS);
                assert_eq!(db.snapshot().tables["Binary"].rows[0][1], FieldVal::Null);
            } else {
                assert_eq!(apply(), ERROR_INSTALL_TRANSFORM_FAILURE);
                assert_eq!(db.snapshot().tables["Binary"].rows[0][1], payload);
            }
        }
    }

    #[test]
    fn object_preceding_the_primary_key_uses_the_key_for_lookup_and_export() {
        let db = Db::new(false);
        let dir = TestDir::new();
        assert_eq!(dir.import(db.0, b"Data\tID\nV0\ti2\nBinary\tID\n"), ERROR_SUCCESS);
        let insert = fixture(0, &[], &[("Binary", &[0x0201, 0, 0x8001])], true);
        let filename = transform_file(&dir, &insert);
        assert_eq!(
            unsafe { MsiDatabaseApplyTransformA(db.0, filename.as_ptr(), 0) },
            ERROR_SUCCESS
        );
        assert_eq!(
            dir.export(db.0, "Binary"),
            b"Data\tID\r\nV0\ti2\r\nBinary\tID\r\n1.ibd\t1\r\n"
        );
        assert_eq!(fs::read(dir.root.join("Binary/1.ibd")).unwrap(), b"payload");
    }

    #[test]
    fn malformed_transform_or_missing_object_does_not_publish_prior_changes() {
        let db = Db::new(false);
        let dir = TestDir::new();
        assert_eq!(
            dir.import(db.0, b"ID\tTitle\ni2\tS0\nItems\tID\n1\told\n"),
            ERROR_SUCCESS
        );
        assert_eq!(dir.import(db.0, b"ID\tBody\ni2\tV0\nBinary\tID\n"), ERROR_SUCCESS);
        let before = db.snapshot().serialize();
        for bad in [
            vec![0x0301, 0x8003, 1],       // too many columns
            vec![2, 0x8001, 2],            // unknown string ID
            vec![2, 0x8001],               // truncated field
            vec![0, 0],                    // NULL non-nullable key
            vec![2, 0x8001, 1, 0, 0x8008], // update, then missing delete
        ] {
            let data = fixture(0, &["new"], &[("Items", &bad)], false);
            let filename = transform_file(&dir, &data);
            assert_eq!(
                unsafe { MsiDatabaseApplyTransformA(db.0, filename.as_ptr(), 0) },
                ERROR_INSTALL_TRANSFORM_FAILURE
            );
            assert_eq!(db.snapshot().serialize(), before);
        }
        // The new table name lives in the string pool. An empty table has
        // no data stream to catch aliases or invalid CFB separators for us.
        for name in ["Bad/Name", "Bad\u{483f}"] {
            let data = fixture(
                0,
                &[name, "ID"],
                &[
                    ("_Tables", &[0x0101, 1]),
                    ("_Columns", &[0x0401, 1, 0, 2, 0xa502]),
                ],
                false,
            );
            let filename = transform_file(&dir, &data);
            assert_eq!(
                unsafe { MsiDatabaseApplyTransformA(db.0, filename.as_ptr(), 0) },
                ERROR_INSTALL_TRANSFORM_FAILURE
            );
            assert_eq!(db.snapshot().serialize(), before);
        }
        let data = fixture(0, &[], &[("Binary", &[0x0201, 0x8001, 1])], false);
        let filename = transform_file(&dir, &data);
        assert_eq!(
            unsafe { MsiDatabaseApplyTransformA(db.0, filename.as_ptr(), 0) },
            ERROR_INSTALL_TRANSFORM_FAILURE
        );
        assert_eq!(db.snapshot().serialize(), before);
    }

    #[test]
    fn transform_error_suppression_requires_matching_flags_and_handles() {
        let db = Db::new(false);
        let dir = TestDir::new();
        assert_eq!(
            dir.import(db.0, b"ID\tTitle\ni2\tS0\nItems\tID\n1\told\n"),
            ERROR_SUCCESS
        );
        database(db.0).unwrap().lock().unwrap().codepage = 1252;
        let bytes = fixture(
            1251,
            &["Items", "Missing", "new"],
            &[
                ("_Tables", &[0x0101, 1, 0, 2]),
                ("Items", &[0x0201, 0x8001, 3, 0, 0x8003, 2, 0x8002, 3]),
            ],
            false,
        );
        let file = transform_file(&dir, &bytes);
        let before = db.snapshot().serialize();
        unsafe {
            assert_eq!(MsiDatabaseApplyTransformA(0, null(), 0), ERROR_INVALID_HANDLE);
            assert_eq!(
                MsiDatabaseApplyTransformW(db.0, null(), 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDatabaseApplyTransformA(db.0, file.as_ptr(), 0x80),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MsiDatabaseApplyTransformA(Db::new(true).0, file.as_ptr(), 0),
                ERROR_ACCESS_DENIED
            );
            for bit in [1, 2, 4, 8, 16, 32] {
                assert_eq!(
                    MsiDatabaseApplyTransformA(db.0, file.as_ptr(), SUPPRESS ^ bit),
                    ERROR_INSTALL_TRANSFORM_FAILURE
                );
                assert_eq!(db.snapshot().serialize(), before);
            }
            assert_eq!(
                MsiDatabaseApplyTransformA(db.0, file.as_ptr(), SUPPRESS),
                ERROR_SUCCESS
            );
            let state = db.snapshot();
            assert_eq!(state.codepage, 1251);
            assert_eq!(state.tables["Items"].rows[0][1], FieldVal::Str("new".into()));
            assert_eq!(
                state.tables["Items"].rows[1],
                [FieldVal::Int(2), FieldVal::Str("new".into())]
            );
            let file = transform_file(&dir, &compound::tests::fixture([0; 16], Vec::new()));
            assert_eq!(
                MsiDatabaseApplyTransformA(db.0, file.as_ptr(), 0),
                ERROR_FUNCTION_FAILED
            );
        }
    }
}
