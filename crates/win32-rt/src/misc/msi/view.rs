// SPDX-License-Identifier: LGPL-2.1-or-later
// MSI views and row identity adapted from Wine 12.0-rc2
// dlls/msi/{msiquery,table,select}.c, copyright Mike McCormack and
// CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! A view retains row identities, not copied records. A later fetch or
//! refresh sees current data without treating a deleted row's replacement
//! as the same object. Only the calling view may update its fetched records.

mod execute;
mod modify;
mod query;
mod select;
mod validation;

use super::*;
use query::{Alter, Command, Filter, Name, Op, Query, Value};
use std::borrow::Cow;
use std::collections::HashSet;

const BAD: u32 = ERROR_BAD_QUERY_SYNTAX;
const FAILED: u32 = ERROR_FUNCTION_FAILED;

type Key = Vec<FieldVal>;
type Row = Vec<FieldVal>;

#[derive(Default, Clone, Debug)]
struct TableState {
    born: u64,
    holds: u32,
    // Ordinary rows in an opened file all use the table birth generation.
    // A distinct serial on insert prevents delete/reinsert aliasing.
    inserted: HashMap<Key, (u64, bool)>,
}

#[derive(Default, Clone, Debug)]
pub(super) struct State {
    serial: u64,
    tables: HashMap<String, TableState>,
}

impl State {
    pub(super) fn reset(&mut self, name: &str) {
        self.serial = self.serial.wrapping_add(1);
        self.tables.insert(
            name.into(),
            TableState {
                born: self.serial,
                ..Default::default()
            },
        );
    }
    /// Replace an entire table without promoting temporary rows or losing
    /// holds. All prior fetches become stale, even for keys still present.
    pub(super) fn replace(&mut self, table: &MsiTable) {
        self.serial = self.serial.wrapping_add(1);
        let state = self.tables.entry(table.name.clone()).or_default();
        state.born = self.serial;
        let prior = std::mem::take(&mut state.inserted);
        if prior.values().any(|(_, temporary)| *temporary) {
            for row in &table.rows {
                let id = key(table, row);
                if prior.get(&id).is_some_and(|(_, temporary)| *temporary) {
                    state.inserted.insert(id, (self.serial, true));
                }
            }
        }
    }
    fn insert(&mut self, name: &str, key: Key, temporary: bool) {
        self.serial = self.serial.wrapping_add(1);
        self.tables
            .entry(name.into())
            .or_default()
            .inserted
            .insert(key, (self.serial, temporary));
    }
    fn forget(&mut self, name: &str, key: &Key) {
        if let Some(state) = self.tables.get_mut(name) {
            state.inserted.remove(key);
        }
    }
    fn row(&self, name: &str, key: &Key) -> (u64, bool) {
        self.tables.get(name).map_or((0, false), |state| {
            state
                .inserted
                .get(key)
                .copied()
                .unwrap_or((state.born, false))
        })
    }

    /// Strip transient columns and rows before encoding table data or its
    /// string pool. Persistent-only tables stay borrowed, including BLOBs.
    pub(super) fn persistent<'a>(&self, table: &'a MsiTable) -> Cow<'a, MsiTable> {
        let count = table.columns.iter().take_while(|c| !temporary(c)).count();
        let has_temp = self
            .tables
            .get(&table.name)
            .is_some_and(|s| s.inserted.values().any(|(_, temp)| *temp));
        if count == table.columns.len() && !has_temp {
            return Cow::Borrowed(table);
        }
        let rows = table
            .rows
            .iter()
            .filter(|r| !has_temp || !self.row(&table.name, &key(table, r)).1)
            .map(|r| r.iter().take(count).cloned().collect())
            .collect();
        Cow::Owned(MsiTable {
            name: table.name.clone(),
            columns: table.columns[..count].to_vec(),
            rows,
            persistent: table.persistent,
        })
    }
}

pub(super) fn temporary(column: &MsiColumn) -> bool {
    query::temporary(column)
}

fn key(table: &MsiTable, row: &[FieldVal]) -> Key {
    table
        .columns
        .iter()
        .zip(row)
        .filter(|(c, _)| c.is_key)
        .map(|(_, v)| v.clone())
        .collect()
}

fn match_key(table: &MsiTable, row: &[FieldVal], target: &Key) -> bool {
    table
        .columns
        .iter()
        .zip(row)
        .filter(|(c, _)| c.is_key)
        .map(|(_, v)| v)
        .eq(target)
}

fn find(table: &MsiTable, target: &Key) -> Option<usize> {
    table
        .rows
        .iter()
        .position(|row| match_key(table, row, target))
}

/// Database-handle property edits share SQL row identity. Deleting and
/// recreating a key must invalidate an old fetch, whereas changing its
/// value must preserve the row, its temporary state and any other fields.
pub(super) fn set_property(
    table: &mut MsiTable,
    state: &mut State,
    name: &str,
    value: Option<&str>,
) -> Result<(), u32> {
    if table.col_index("Property") != Some(0)
        || table.col_index("Value") != Some(1)
        || !table.columns[0].is_key
        || table.columns[1..].iter().any(|c| c.is_key)
        || table.columns[..2].iter().any(|c| {
            !matches!(
                c.col_type.as_bytes().first(),
                Some(b's' | b'S' | b'l' | b'L')
            )
        })
    {
        return Err(ERROR_INVALID_TABLE);
    }
    let id = vec![FieldVal::Str(name.to_owned())];
    let index = find(table, &id);
    if let Some(text) = value {
        let mut row = match index {
            Some(i) => table.rows[i].clone(),
            None => vec![FieldVal::Null; table.columns.len()],
        };
        if row.len() != table.columns.len() {
            return Err(ERROR_INVALID_DATA);
        }
        row[0] = id[0].clone();
        row[1] = FieldVal::Str(text.to_owned());
        validation::normalize(table, &mut row)?;
        if let Some(i) = index {
            table.rows[i] = row;
        } else {
            state.insert(&table.name, id, false);
            table.rows.push(row);
        }
    } else if let Some(i) = index {
        state.forget(&table.name, &id);
        table.rows.remove(i);
    }
    Ok(())
}

fn catalog(name: &str) -> bool {
    name.eq_ignore_ascii_case("_Tables") || name.eq_ignore_ascii_case("_Columns")
}

fn storage_catalog(name: &str) -> bool {
    name.eq_ignore_ascii_case("_Streams") || name.eq_ignore_ascii_case("_Storages")
}
pub(super) fn virtual_table(name: &str) -> bool {
    catalog(name) || storage_catalog(name)
}

type Snapshots = HashMap<String, MsiTable>;

fn source<'a>(
    db: &'a MsiDatabase,
    snapshots: &'a Snapshots,
    name: &str,
) -> Result<Cow<'a, MsiTable>, u32> {
    if let Some(copy) = snapshots.get(name) {
        Ok(Cow::Borrowed(copy))
    } else {
        table(db, name)
    }
}

fn reserved(name: &str) -> bool {
    catalog(name)
        || [
            "_Streams",
            "_Storages",
            "_StringData",
            "_StringPool",
            "_TransformView",
        ]
        .iter()
        .any(|n| name.eq_ignore_ascii_case(n))
}

/// Synthesize catalogs from the live schema. Results change immediately
/// after CREATE, ALTER, DROP, an IDT import or a transform.
pub(super) fn table<'a>(db: &'a MsiDatabase, name: &str) -> Result<Cow<'a, MsiTable>, u32> {
    if storage_catalog(name) {
        return Ok(Cow::Owned(interchange::storage_schema(name)));
    }
    if catalog(name) {
        let [tables, columns] = compound::write::catalogs(db).ok_or(FAILED)?;
        return Ok(Cow::Owned(if name.eq_ignore_ascii_case("_Tables") {
            tables
        } else {
            columns
        }));
    }
    let key = db.find_table_key(name).ok_or(BAD)?;
    db.tables.get(&key).map(Cow::Borrowed).ok_or(BAD)
}

#[derive(Clone)]
struct RowId {
    key: Key,
    serial: u64,
    index: usize,
}

impl RowId {
    fn new(state: &State, table: &MsiTable, index: usize) -> Self {
        let key = key(table, &table.rows[index]);
        let serial = state.row(&table.name, &key).0;
        Self { key, serial, index }
    }
    fn locate(&self, state: &State, table: &MsiTable) -> Option<usize> {
        if state.row(&table.name, &self.key).0 != self.serial {
            return None;
        }
        if table
            .rows
            .get(self.index)
            .is_some_and(|row| match_key(table, row, &self.key))
        {
            Some(self.index)
        } else {
            find(table, &self.key)
        }
    }
}

#[derive(Clone)]
pub(super) struct Origin {
    pub(super) view: MSIHANDLE,
    rows: Vec<RowId>,
}

#[derive(Copy, Clone, PartialEq, Eq, Hash)]
struct Column(usize, usize);

pub(super) struct MsiView {
    db: Arc<Mutex<MsiDatabase>>,
    query: Query,
    executed: bool,
    pub(super) result_cols: Vec<MsiColumn>,
    columns: Vec<Column>,
    // Entries refer to the rows selected at the last execution. Subsequent
    // insertions do not unexpectedly move a caller's active cursor.
    results: Vec<Vec<RowId>>,
    cursor: usize,
    snapshots: Snapshots,
    issues: Vec<validation::Issue>,
    issue_index: usize,
}

fn query_error(db: &MsiDatabase, sql: &str, query: Option<&Query>) {
    let path = db
        .path
        .as_deref()
        .and_then(crate::path::to_win)
        .map_or(FieldVal::Null, FieldVal::Str);
    let missing = |name: &str| !virtual_table(name) && db.find_table_key(name).is_none();
    let unknown = query.and_then(|q| match &q.command {
        Command::Select { tables, .. } => tables.iter().find(|name| missing(name)),
        Command::Drop(name)
        | Command::Alter(name, _)
        | Command::Insert { table: name, .. }
        | Command::Update { table: name, .. }
        | Command::Delete { table: name, .. }
            if missing(name) =>
        {
            Some(name)
        }
        _ => None,
    });
    let mut fields = vec![
        FieldVal::Null,
        FieldVal::Int(if unknown.is_some() { 2228 } else { 2237 }),
        path,
    ];
    if let Some(name) = unknown {
        fields.push(FieldVal::Str(name.clone()));
    }
    fields.push(FieldVal::Str(sql.to_owned()));
    set_error_record(Some(MsiRecord { fields }));
}

impl MsiView {
    pub(super) fn open(db: Arc<Mutex<MsiDatabase>>, sql: &str) -> Result<Self, u32> {
        let query = query::parse(sql).inspect_err(|_| {
            let data = db.lock().unwrap_or_else(|e| e.into_inner());
            query_error(&data, sql, None);
        })?;
        let (result_cols, columns) = {
            let data = db.lock().unwrap_or_else(|e| e.into_inner());
            execute::schema(&data, &query.command)
                .inspect_err(|_| query_error(&data, sql, Some(&query)))?
        };
        Ok(Self {
            db,
            query,
            executed: false,
            result_cols,
            columns,
            results: Vec::new(),
            cursor: 0,
            snapshots: Snapshots::new(),
            issues: Vec::new(),
            issue_index: 0,
        })
    }

    fn close(&mut self) {
        self.executed = false;
        self.results.clear();
        self.cursor = 0;
        self.snapshots.clear();
        self.issues.clear();
        self.issue_index = 0;
    }

    fn execute(&mut self, params: Option<&MsiRecord>) -> Result<(), u32> {
        self.close();
        if params.map_or(0, |rec| rec.field_count() as usize) < self.query.parameters {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let (schema, columns) = execute::schema(&db, &self.query.command)?;
        let args = params.map_or(&[][..], |rec| rec.fields.as_slice());
        if let Command::Select {
            tables,
            filter,
            order,
            distinct,
            ..
        } = &self.query.command
        {
            // Never reread physical streams or rebuild catalogs for each
            // fetch. Database-backed data rows retain live row identities.
            let mut snapshots = Snapshots::new();
            for name in tables {
                if virtual_table(name) {
                    let copy = if catalog(name) {
                        table(&db, name)?.into_owned()
                    } else {
                        interchange::storage_table(&db, name)?
                    };
                    snapshots.insert(name.clone(), copy);
                }
            }
            self.results = select::run(
                &db, &snapshots, tables, &columns, filter, order, *distinct, args,
            )?;
            self.snapshots = snapshots;
        } else {
            execute::change(&mut db, &self.query.command, args)?;
        }
        self.result_cols = schema;
        self.columns = columns;
        self.executed = true;
        Ok(())
    }

    fn fetch(&mut self) -> Result<(MsiRecord, Vec<RowId>), u32> {
        if !self.executed {
            return Err(FAILED);
        }
        let Command::Select { tables, .. } = &self.query.command else {
            return Err(ERROR_NO_MORE_ITEMS);
        };
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(ids) = self.results.get(self.cursor) {
            self.cursor += 1;
            let mut record = MsiRecord::new(self.columns.len() as u32);
            record.fields[0] = FieldVal::Int(1);
            match projected(
                &db,
                &self.snapshots,
                tables,
                ids,
                &self.columns,
                &mut record,
            ) {
                Ok(()) => return Ok((record, ids.clone())),
                Err(ERROR_NO_MORE_ITEMS) => continue,
                Err(e) => return Err(e),
            }
        }
        self.cursor = 0;
        Err(ERROR_NO_MORE_ITEMS)
    }

    pub(super) fn error(&mut self, write: impl FnOnce(&str) -> u32) -> i32 {
        let issue = self.issues.get(self.issue_index);
        let rc = write(issue.map_or("", |i| i.column.as_str()));
        match rc {
            ERROR_MORE_DATA => -2,
            ERROR_SUCCESS => {
                if let Some(issue) = issue {
                    self.issue_index += 1;
                    issue.code
                } else {
                    0
                }
            }
            _ => -3,
        }
    }

    /// Automation View.GetError cycles back to the first issue after a
    /// "00" terminator. Native MsiViewGetError retains an exhausted cursor.
    pub(super) fn automation_error(&mut self) -> String {
        let mut name = String::new();
        let status = self.error(|column| {
            name.push_str(column);
            ERROR_SUCCESS
        });
        if status == 0 {
            self.issue_index = 0;
        }
        format!("{status:02}{name}")
    }
}

/// Bound the aggregate bytes copied by a single projection or UPDATE. A
/// small SQL command may reference a large object field many times.
const ROW_BUDGET: usize = 256 * 1024 * 1024;
fn charge(left: &mut usize, value: &FieldVal) -> Result<(), u32> {
    let bytes = match value {
        FieldVal::Str(text) => text.len(),
        FieldVal::Stream { data, .. } => data.len(),
        _ => 0,
    };
    *left = left
        .checked_sub(bytes.saturating_add(std::mem::size_of::<FieldVal>()))
        .ok_or(ERROR_OUTOFMEMORY)?;
    Ok(())
}

fn projected(
    db: &MsiDatabase,
    snapshots: &Snapshots,
    tables: &[String],
    ids: &[RowId],
    columns: &[Column],
    record: &mut MsiRecord,
) -> Result<(), u32> {
    let mut budget = ROW_BUDGET;
    for (source, (name, id)) in tables.iter().zip(ids).enumerate() {
        let tbl = self::source(db, snapshots, name)?;
        let index = id.locate(&db.sql, &tbl).ok_or(ERROR_NO_MORE_ITEMS)?;
        for (slot, &Column(t, c)) in columns.iter().enumerate() {
            if source != t {
                continue;
            }
            let value = tbl.rows[index].get(c).ok_or(FAILED)?;
            charge(&mut budget, value)?;
            *record.fields.get_mut(slot + 1).ok_or(ERROR_INVALID_DATA)? = value.clone();
        }
    }
    Ok(())
}

pub(super) fn close(state: &mut MsiGlobalState, h: MSIHANDLE) -> u32 {
    let Some(MsiObject::View(view)) = state.handles.get_mut(&h) else {
        return ERROR_INVALID_HANDLE;
    };
    view.close();
    state.origins.retain(|_, origin| origin.view != h);
    ERROR_SUCCESS
}

pub(super) fn execute(state: &mut MsiGlobalState, h: MSIHANDLE, params: MSIHANDLE) -> u32 {
    let params = if params == 0 {
        None
    } else {
        let Some(MsiObject::Record(record)) = state.handles.get(&params) else {
            return ERROR_INVALID_HANDLE;
        };
        Some(record.clone())
    };
    let Some(MsiObject::View(view)) = state.handles.get_mut(&h) else {
        return ERROR_INVALID_HANDLE;
    };
    state.origins.retain(|_, origin| origin.view != h);
    view.execute(params.as_ref()).err().unwrap_or(ERROR_SUCCESS)
}

pub(super) fn fetch(state: &mut MsiGlobalState, h: MSIHANDLE) -> Result<MSIHANDLE, u32> {
    let Some(MsiObject::View(view)) = state.handles.get_mut(&h) else {
        return Err(ERROR_INVALID_HANDLE);
    };
    let (record, rows) = view.fetch()?;
    let handle = state.alloc(MsiObject::Record(record));
    state.origins.insert(handle, Origin { view: h, rows });
    Ok(handle)
}

pub(super) fn modify(
    state: &mut MsiGlobalState,
    h: MSIHANDLE,
    mode: i32,
    record: MSIHANDLE,
) -> u32 {
    let Some(MsiObject::Record(rec)) = state.handles.get(&record) else {
        return ERROR_INVALID_HANDLE;
    };
    let mut rec = rec.clone();
    let Some(MsiObject::View(view)) = state.handles.get_mut(&h) else {
        return ERROR_INVALID_HANDLE;
    };
    view.issues.clear();
    view.issue_index = 0;
    let origin = state.origins.get(&record).filter(|o| o.view == h);
    match modify::apply(view, mode, &mut rec, origin) {
        Err(error) => error,
        Ok(next) => {
            if let Some(rows) = next {
                state.origins.insert(record, Origin { view: h, rows });
            } else if mode == MSIMODIFY_DELETE {
                state.origins.remove(&record);
            }
            if matches!(mode, MSIMODIFY_SEEK | MSIMODIFY_REFRESH) {
                state.handles.insert(record, MsiObject::Record(rec));
            }
            ERROR_SUCCESS
        }
    }
}

#[cfg(test)]
mod tests;
