// SPDX-License-Identifier: LGPL-2.1-or-later
// Row modification adapted from Wine 12.0-rc2 dlls/msi/{msiquery,select,
// table,where}.c and tests/db.c. Copyright Mike McCormack and CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! MsiViewModify uses logical record fields in projection order. Fetched
//! records can update omitted-key projections, but a standalone SEEK needs
//! all key values. Refreshes and seeks leave enumeration position untouched.

use super::*;

fn update(
    db: &mut MsiDatabase,
    tables: &[String],
    columns: &[Column],
    record: &MsiRecord,
    ids: &[RowId],
) -> Result<(), u32> {
    // Validate every participating table before applying even the first
    // part of an UPDATE through a join.
    let mut changes = Vec::new();
    for (source, (name, id)) in tables.iter().zip(ids).enumerate() {
        let key = db.find_table_key(name).ok_or(FAILED)?;
        let t = &db.tables[&key];
        let index = id.locate(&db.sql, t).ok_or(FAILED)?;
        if t.rows[index].len() != t.columns.len() {
            return Err(FAILED);
        }
        let mut fields = Vec::new();
        for (slot, &Column(ti, ci)) in columns.iter().enumerate() {
            if ti != source {
                continue;
            }
            let mut value = record.fields[slot + 1].clone();
            validation::field(t.columns.get(ci).ok_or(FAILED)?, &mut value).map_err(|_| FAILED)?;
            if t.columns[ci].is_key {
                if t.rows[index].get(ci) != Some(&value) {
                    return Err(FAILED);
                }
            } else {
                fields.push((ci, value));
            }
        }
        changes.push((key, index, fields));
    }
    for (name, index, fields) in changes {
        let row = &mut db.tables.get_mut(&name).ok_or(FAILED)?.rows[index];
        for (ci, value) in fields {
            *row.get_mut(ci).ok_or(FAILED)? = value;
        }
    }
    Ok(())
}

pub(super) fn apply(
    view: &mut MsiView,
    mode: i32,
    record: &mut MsiRecord,
    origin: Option<&Origin>,
) -> Result<Option<Vec<RowId>>, u32> {
    let Command::Select { tables, .. } = &view.query.command else {
        return Err(FAILED);
    };
    if !view.executed {
        return Err(FAILED);
    }
    if !(MSIMODIFY_SEEK..=MSIMODIFY_VALIDATE_DELETE).contains(&mode) {
        return Err(ERROR_INVALID_DATA);
    }
    if tables.len() != 1 && !matches!(mode, MSIMODIFY_UPDATE | MSIMODIFY_REFRESH) {
        return Err(FAILED);
    }
    let count = record.field_count() as usize;
    if count < view.columns.len() && mode != MSIMODIFY_VALIDATE_FIELD {
        return Err(ERROR_INVALID_DATA);
    }
    let mut db = view.db.lock().unwrap_or_else(|e| e.into_inner());
    if (db.read_only || tables.iter().any(|name| reserved(name)))
        && !matches!(
            mode,
            MSIMODIFY_SEEK | MSIMODIFY_REFRESH | MSIMODIFY_VALIDATE..=MSIMODIFY_VALIDATE_DELETE
        )
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    // Standalone ASSIGN, INSERT and SEEK records are not tied to a
    // fetched row. Reject a stale projection before interpreting fields.
    for (&Column(table, column), expected) in view.columns.iter().zip(&view.result_cols) {
        if source(&db, &view.snapshots, &tables[table])?
            .columns
            .get(column)
            != Some(expected)
        {
            return Err(FAILED);
        }
    }
    if mode == MSIMODIFY_REFRESH {
        let ids = &origin.ok_or(FAILED)?.rows;
        return projected(&db, &view.snapshots, tables, ids, &view.columns, record)
            .map(|_| None)
            .map_err(|_| FAILED);
    }
    if view.columns.iter().collect::<HashSet<_>>().len() != view.columns.len() {
        return Err(FAILED);
    }
    if mode == MSIMODIFY_UPDATE {
        update(
            &mut db,
            tables,
            &view.columns,
            record,
            &origin.ok_or(FAILED)?.rows,
        )?;
        return Ok(None);
    }
    if let Some(tbl) = view.snapshots.get(&tables[0]) {
        if mode != MSIMODIFY_SEEK {
            return Err(FAILED);
        }
        let mut k = Vec::new();
        for (i, c) in tbl.columns.iter().enumerate().filter(|(_, c)| c.is_key) {
            let index = view
                .columns
                .iter()
                .position(|p| *p == Column(0, i))
                .ok_or(FAILED)?;
            let mut value = record.fields[index + 1].clone();
            validation::field(c, &mut value).map_err(|_| FAILED)?;
            k.push(value);
        }
        let ids = vec![RowId::new(&db.sql, tbl, find(tbl, &k).ok_or(FAILED)?)];
        projected(&db, &view.snapshots, tables, &ids, &view.columns, record)?;
        return Ok(Some(ids));
    }
    let name = db.find_table_key(&tables[0]).ok_or(FAILED)?;
    let t = &db.tables[&name];
    let (selected, mut row) = {
        let mut selected = HashSet::new();
        let mut row = vec![FieldVal::Null; t.columns.len()];
        for (&Column(_, ci), value) in view.columns.iter().zip(record.fields.iter().skip(1)) {
            *row.get_mut(ci).ok_or(FAILED)? = value.clone();
            selected.insert(ci);
        }
        (selected, row)
    };
    let from_original = matches!(
        mode,
        MSIMODIFY_VALIDATE | MSIMODIFY_VALIDATE_DELETE | MSIMODIFY_REPLACE | MSIMODIFY_DELETE
    );
    let original = if from_original {
        let id = origin.and_then(|o| o.rows.first()).ok_or(FAILED)?;
        let index = id.locate(&db.sql, t).ok_or(FAILED)?;
        if mode == MSIMODIFY_VALIDATE_DELETE {
            validation::validate_delete(&db, t, index, &mut view.issues)?;
            return Ok(None);
        }
        if mode == MSIMODIFY_DELETE {
            db.sql.forget(&name, &id.key);
            db.tables.get_mut(&name).ok_or(FAILED)?.rows.remove(index);
            return Ok(None);
        }
        for (ci, value) in row.iter_mut().enumerate() {
            if !selected.contains(&ci) {
                *value = t.rows[index].get(ci).ok_or(FAILED)?.clone();
            }
        }
        Some((index, id))
    } else {
        None
    };
    if (MSIMODIFY_VALIDATE..=MSIMODIFY_VALIDATE_FIELD).contains(&mode) {
        validation::validate(&db, t, &mut row, &selected, mode, &mut view.issues)?;
        return Ok(None);
    }
    for (i, col) in t.columns.iter().enumerate().filter(|(_, c)| c.is_key) {
        if original.is_none() && !selected.contains(&i) {
            return Err(FAILED);
        }
        validation::field(col, &mut row[i]).map_err(|_| FAILED)?;
    }
    let target = key(t, &row);
    if target.is_empty() {
        return Err(FAILED);
    }
    let existing = find(t, &target);
    if mode == MSIMODIFY_SEEK {
        let id = RowId::new(&db.sql, t, existing.ok_or(FAILED)?);
        let ids = vec![id];
        projected(&db, &view.snapshots, tables, &ids, &view.columns, record)?;
        return Ok(Some(ids));
    }
    if let Some((index, id)) = original {
        if existing.is_some_and(|i| i != index) {
            return Err(FAILED);
        }
        validation::normalize(t, &mut row)?;
        if target != id.key {
            let temporary = db.sql.row(&name, &id.key).1;
            db.sql.forget(&name, &id.key);
            db.sql.insert(&name, target, temporary);
        }
        db.tables.get_mut(&name).ok_or(FAILED)?.rows[index] = row;
        return Ok(Some(vec![RowId::new(&db.sql, &db.tables[&name], index)]));
    }
    if let Some(index) = existing {
        if !matches!(mode, MSIMODIFY_ASSIGN | MSIMODIFY_MERGE) {
            return Err(FAILED);
        }
        for (ci, v) in row.iter_mut().enumerate() {
            if !selected.contains(&ci) {
                *v = t.rows[index].get(ci).ok_or(FAILED)?.clone();
            }
        }
        validation::normalize(t, &mut row)?;
        if mode == MSIMODIFY_MERGE {
            if row != t.rows[index] {
                return Err(FAILED);
            }
        } else {
            db.tables.get_mut(&name).ok_or(FAILED)?.rows[index] = row;
        }
        return Ok(None);
    }
    let MsiDatabase { tables, sql, .. } = &mut *db;
    let id = execute::insert(
        tables.get_mut(&name).ok_or(FAILED)?,
        sql,
        row,
        mode == MSIMODIFY_INSERT_TEMPORARY,
    )?;
    if matches!(mode, MSIMODIFY_INSERT | MSIMODIFY_INSERT_TEMPORARY) {
        Ok(Some(vec![id]))
    } else {
        Ok(None)
    }
}
