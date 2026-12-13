// SPDX-License-Identifier: LGPL-2.1-or-later
// Table updates adapted from Wine 12.0-rc2 dlls/msi/{create,alter,insert,
// update,delete,table}.c, copyright Mike McCormack and CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Prepare schema and bind all input before mutating the target table.

use super::*;

fn column_ids<'a>(
    table: &MsiTable,
    names: impl Iterator<Item = &'a String>,
) -> Result<Vec<usize>, u32> {
    let mut columns = Vec::new();
    for name in names {
        let ci = table.col_index(name).ok_or(BAD)?;
        if columns.contains(&ci) {
            return Err(BAD);
        }
        columns.push(ci);
    }
    Ok(columns)
}

pub(super) fn schema(
    db: &MsiDatabase,
    command: &Command,
) -> Result<(Vec<MsiColumn>, Vec<Column>), u32> {
    match command {
        Command::Create(new, _) => {
            if reserved(&new.name) || db.find_table_key(&new.name).is_some() {
                return Err(BAD);
            }
        }
        Command::Drop(name) => {
            table(db, name)?;
        }
        Command::Alter(name, op) => {
            let t = table(db, name)?;
            if let Alter::Add(c, _) = op {
                if t.columns.len() >= 255
                    || t.col_index(&c.name).is_some()
                    || !query::temporary(c) && t.columns.iter().any(query::temporary)
                {
                    return Err(BAD);
                }
            }
        }
        Command::Insert {
            table: name,
            columns,
            values,
            ..
        } => {
            let t = table(db, name)?;
            if columns.is_empty() {
                if values.len() != t.columns.len() {
                    return Err(BAD);
                }
            } else {
                column_ids(&t, columns.iter())?;
            }
        }
        Command::Select {
            tables,
            columns,
            filter,
            order,
            ..
        } => {
            return select::schema(db, tables, columns, filter, order);
        }
        Command::Update {
            table: name,
            set,
            filter,
        } => {
            let t = table(db, name)?;
            let ids = column_ids(&t, set.iter().map(|(c, _)| c))?;
            if ids.iter().any(|&i| t.columns[i].is_key) {
                return Err(BAD);
            }
            select::where_clause(&t, filter, &[])?;
        }
        Command::Delete {
            table: name,
            filter,
        } => {
            select::where_clause(table(db, name)?.as_ref(), filter, &[])?;
        }
    }
    Ok((Vec::new(), Vec::new()))
}

fn writable<'a>(
    db: &'a mut MsiDatabase,
    name: &str,
) -> Result<(&'a mut MsiTable, &'a mut State), u32> {
    if db.read_only || reserved(name) {
        return Err(ERROR_ACCESS_DENIED);
    }
    let key = db.find_table_key(name).ok_or(ERROR_INVALID_TABLE)?;
    let table = db.tables.get_mut(&key).ok_or(ERROR_INVALID_TABLE)?;
    Ok((table, &mut db.sql))
}

fn value<'a>(input: &'a Value, args: &'a [FieldVal]) -> Result<&'a FieldVal, u32> {
    match input {
        Value::Constant(v) => Ok(v),
        Value::Parameter(i) => args.get(*i).ok_or(ERROR_INVALID_PARAMETER),
        Value::Field(_) => Err(BAD),
    }
}

fn alter(db: &mut MsiDatabase, name: &str, op: &Alter) -> Result<(), u32> {
    let key = db.find_table_key(name).ok_or(BAD)?;
    let table = db.tables.get_mut(&key).ok_or(BAD)?;
    if key.eq_ignore_ascii_case("_TransformView") && !table.persistent && matches!(op, Alter::Free)
    {
        db.tables.remove(&key);
        db.sql.reset(&key);
        return Ok(());
    }
    if db.read_only || reserved(name) {
        return Err(ERROR_ACCESS_DENIED);
    }
    let state = db.sql.tables.entry(key.clone()).or_default();
    match op {
        Alter::Hold => {
            state.holds = state.holds.checked_add(1).ok_or(FAILED)?;
        }
        Alter::Free => {
            if state.holds == 0 {
                return Err(FAILED);
            }
            state.holds -= 1;
            if state.holds == 0 {
                let count = table
                    .columns
                    .iter()
                    .take_while(|c| !query::temporary(c))
                    .count();
                if count == 0 {
                    db.tables.remove(&key);
                    db.sql.reset(&key);
                } else if count < table.columns.len() {
                    table.columns.truncate(count);
                    for row in &mut table.rows {
                        row.truncate(count);
                    }
                    // Do not let a stale projection read or modify a new
                    // column which subsequently reuses the same position.
                    db.sql.replace(table);
                }
            }
        }
        Alter::Add(column, hold) => {
            // Adding a required column cannot give existing rows valid
            // values. Require the caller to use a nullable column instead.
            if !table.rows.is_empty() && column.col_type.as_bytes()[0].is_ascii_lowercase() {
                return Err(FAILED);
            }
            if *hold {
                state.holds = state.holds.checked_add(1).ok_or(FAILED)?;
            }
            if query::temporary(column) && state.holds == 0 {
                return Ok(());
            }
            table.columns.push(column.clone());
            for row in &mut table.rows {
                row.push(FieldVal::Null);
            }
        }
    }
    Ok(())
}

pub(super) fn insert(
    table: &mut MsiTable,
    state: &mut State,
    mut row: Row,
    temporary: bool,
) -> Result<RowId, u32> {
    validation::normalize(table, &mut row)?;
    let target = key(table, &row);
    if target.is_empty() || find(table, &target).is_some() {
        return Err(FAILED);
    }
    let index = table.rows.len();
    table.rows.try_reserve(1).map_err(|_| ERROR_OUTOFMEMORY)?;
    table.rows.push(row);
    state.insert(&table.name, target, temporary);
    Ok(RowId::new(state, table, index))
}

pub(super) fn change(
    db: &mut MsiDatabase,
    command: &Command,
    args: &[FieldVal],
) -> Result<(), u32> {
    match command {
        Command::Create(table, hold) => {
            if db.read_only {
                return Err(ERROR_ACCESS_DENIED);
            }
            db.sql.reset(&table.name);
            if *hold {
                db.sql.tables.entry(table.name.clone()).or_default().holds = 1;
            }
            let mut created = table.clone();
            if !hold {
                // With no outstanding hold a temporary definition is
                // released as soon as the creating operation completes.
                created.columns.retain(|c| !query::temporary(c));
            }
            if !created.columns.is_empty() {
                db.tables.insert(table.name.clone(), created);
            }
        }
        Command::Drop(name) => {
            if db.read_only || reserved(name) {
                return Err(ERROR_ACCESS_DENIED);
            }
            let key = db.find_table_key(name).ok_or(ERROR_INVALID_TABLE)?;
            db.tables.remove(&key);
            db.sql.reset(&key);
        }
        Command::Alter(name, op) => alter(db, name, op)?,
        Command::Insert {
            table: name,
            columns,
            values,
            temporary,
        } => {
            let (t, state) = writable(db, name)?;
            let ids = if columns.is_empty() {
                (0..t.columns.len()).collect()
            } else {
                column_ids(t, columns.iter())?
            };
            let mut row = vec![FieldVal::Null; t.columns.len()];
            let mut budget = ROW_BUDGET;
            for (&ci, input) in ids.iter().zip(values) {
                let field = value(input, args)?;
                charge(&mut budget, field)?;
                row[ci] = field.clone();
            }
            insert(t, state, row, *temporary)?;
        }
        Command::Update {
            table: name,
            set,
            filter,
        } => {
            let (t, _) = writable(db, name)?;
            let predicate = select::where_clause(t, filter, args)?;
            let ids = column_ids(t, set.iter().map(|(c, _)| c))?;
            let mut fields = Vec::with_capacity(set.len());
            for (&ci, (_, input)) in ids.iter().zip(set) {
                let mut v = value(input, args)?.clone();
                validation::field(&t.columns[ci], &mut v).map_err(|_| FAILED)?;
                fields.push((ci, v));
            }
            // Check the complete write size before mutating even one row.
            let mut budget = ROW_BUDGET;
            for row in t.rows.iter().filter(|row| predicate.includes(row)) {
                if row.len() != t.columns.len() {
                    return Err(FAILED);
                }
                for (_, value) in &fields {
                    charge(&mut budget, value)?;
                }
            }
            for row in t.rows.iter_mut().filter(|row| predicate.includes(row)) {
                for (ci, value) in &fields {
                    row[*ci] = value.clone();
                }
            }
        }
        Command::Delete {
            table: name,
            filter,
        } => {
            let (t, state) = writable(db, name)?;
            let predicate = select::where_clause(t, filter, args)?;
            let indices = t
                .columns
                .iter()
                .enumerate()
                .filter(|(_, c)| c.is_key)
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            t.rows.retain(|row| {
                let remove = predicate.includes(row);
                if remove {
                    let target = indices
                        .iter()
                        .filter_map(|&i| row.get(i).cloned())
                        .collect();
                    state.forget(&t.name, &target);
                }
                !remove
            });
        }
        Command::Select { .. } => return Err(BAD),
    }
    Ok(())
}
