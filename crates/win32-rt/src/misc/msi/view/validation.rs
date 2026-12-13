// SPDX-License-Identifier: LGPL-2.1-or-later
// Column types and validation codes adapted from Wine 12.0-rc2
// dlls/msi/{table,msiquery}.c and include/msiquery.h.
// Copyright 2002–2005 Mike McCormack for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Structural checks and explicit _Validation metadata. References:
//! Microsoft Learn, _Validation Table, Column Data Types, MsiViewGetErrorW.

use super::*;

pub(super) struct Issue {
    pub column: String,
    pub code: i32,
}

const DUPLICATE: i32 = 1;
const REQUIRED: i32 = 2;
const BADLINK: i32 = 3;
const OVERFLOW: i32 = 4;
const UNDERFLOW: i32 = 5;
const NOTINSET: i32 = 6;
const BADVERSION: i32 = 7;
const BADCASE: i32 = 8;
const BADGUID: i32 = 9;
const BADIDENTIFIER: i32 = 11;
const BADLANGUAGE: i32 = 12;
const MISSINGDATA: i32 = 22;
const BADCATEGORY: i32 = 23;
const BADKEYTABLE: i32 = 24;
const BADMAXMINVALUES: i32 = 25;
const STRINGOVERFLOW: i32 = 28;

pub(super) fn field(column: &MsiColumn, value: &mut FieldVal) -> Result<(), i32> {
    let kind = *column.col_type.as_bytes().first().ok_or(BADCATEGORY)?;
    let width = column
        .col_type
        .get(1..)
        .and_then(|w| w.parse::<usize>().ok())
        .ok_or(BADCATEGORY)?;
    if matches!(value,FieldVal::Str(s) if s.is_empty())
        || matches!(value, FieldVal::Int(MSI_NULL_INTEGER))
    {
        *value = FieldVal::Null;
    }
    if *value == FieldVal::Null {
        if kind.is_ascii_lowercase() {
            return Err(REQUIRED);
        }
        return Ok(());
    }
    match kind.to_ascii_lowercase() {
        b'i' | b'j' => {
            let n = match value {
                FieldVal::Int(n) => *n,
                FieldVal::Str(s) => s.parse::<i32>().map_err(|_| BADCATEGORY)?,
                _ => return Err(BADCATEGORY),
            };
            if n == MSI_NULL_INTEGER || width == 2 && n < -32767 {
                return Err(UNDERFLOW);
            }
            if width == 2 && n > 32767 {
                return Err(OVERFLOW);
            }
            *value = FieldVal::Int(n);
        }
        b's' | b'l' | b'g' => {
            if let FieldVal::Int(n) = value {
                *value = FieldVal::Str(n.to_string());
            }
            let FieldVal::Str(s) = value else {
                return Err(BADCATEGORY);
            };
            if width != 0 && s.encode_utf16().count() > width {
                return Err(STRINGOVERFLOW);
            }
        }
        b'v' => {
            let FieldVal::Stream { pos, .. } = value else {
                return Err(BADCATEGORY);
            };
            *pos = 0;
        }
        _ => return Err(BADCATEGORY),
    }
    Ok(())
}

pub(super) fn normalize(table: &MsiTable, row: &mut [FieldVal]) -> Result<(), u32> {
    if table.columns.len() != row.len() {
        return Err(ERROR_INVALID_DATA);
    }
    for (column, value) in table.columns.iter().zip(row) {
        field(column, value).map_err(|_| FAILED)?;
    }
    Ok(())
}

struct Rule<'a> {
    schema: &'a MsiTable,
    row: &'a [FieldVal],
}
impl<'a> Rule<'a> {
    fn get(&self, name: &str) -> Option<&'a FieldVal> {
        self.row.get(self.schema.col_index(name)?)
    }
    fn text(&self, name: &str) -> Option<&'a str> {
        match self.get(name)? {
            FieldVal::Str(s) => Some(s),
            _ => None,
        }
    }
    fn number(&self, name: &str) -> Option<i32> {
        match self.get(name)? {
            FieldVal::Int(n) => Some(*n),
            FieldVal::Str(s) => s.parse().ok(),
            _ => None,
        }
    }

    fn check(&self, db: &MsiDatabase, value: &FieldVal) -> Result<Option<i32>, u32> {
        if *value == FieldVal::Null {
            return Ok((self.text("Nullable") == Some("N")).then_some(REQUIRED));
        }
        if let FieldVal::Int(n) = value {
            let (low, high) = (self.number("MinValue"), self.number("MaxValue"));
            if matches!((low,high),(Some(a),Some(b)) if a>b) {
                return Ok(Some(BADMAXMINVALUES));
            }
            if low.is_some_and(|v| *n < v) {
                return Ok(Some(UNDERFLOW));
            }
            if high.is_some_and(|v| *n > v) {
                return Ok(Some(OVERFLOW));
            }
        }
        if let Some(set) = self.text("Set") {
            let allowed = set.split(';').any(|member| match value {
                FieldVal::Int(n) => member.parse::<i32>().ok() == Some(*n),
                FieldVal::Str(s) => member == s,
                _ => false,
            });
            if !allowed {
                return Ok(Some(NOTINSET));
            }
        }
        if let Some(names) = self.text("KeyTable") {
            let Some(index @ 1..=32) = self.number("KeyColumn") else {
                return Ok(Some(BADKEYTABLE));
            };
            let col = index as usize - 1;
            let mut has_target = false;
            let mut linked = false;
            for name in names.split(';') {
                let Some(tbl) = db.find_table_key(name).and_then(|n| db.tables.get(&n)) else {
                    continue;
                };
                if col >= tbl.columns.len() {
                    continue;
                }
                has_target = true;
                if tbl.rows.iter().any(|row| row.get(col) == Some(value)) {
                    linked = true;
                    break;
                }
            }
            if !has_target {
                return Ok(Some(BADKEYTABLE));
            }
            if !linked {
                return Ok(Some(BADLINK));
            }
        }
        let Some(category) = self.text("Category") else {
            return Ok(None);
        };
        let FieldVal::Str(text) = value else {
            if matches!(value, FieldVal::Stream { .. }) && category != "Binary" {
                return Ok(Some(BADCATEGORY));
            }
            return Ok(None);
        };
        let issue = match category {
            "Text" => None,
            "UpperCase" => (text.to_uppercase() != *text).then_some(BADCASE),
            "LowerCase" => (text.to_lowercase() != *text).then_some(BADCASE),
            "Guid" => (!is_valid_guid_braced(text) || text.bytes().any(|c| c.is_ascii_lowercase()))
                .then_some(BADGUID),
            "Version" => {
                let mut parts = text.split('.');
                let valid = parts.clone().count() <= 4
                    && parts.all(|part| {
                        !part.is_empty()
                            && part.bytes().all(|c| c.is_ascii_digit())
                            && part.parse::<u16>().is_ok()
                    });
                (!valid).then_some(BADVERSION)
            }
            "Identifier" => {
                let valid = text
                    .as_bytes()
                    .first()
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
                    && text
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.'));
                (!valid).then_some(BADIDENTIFIER)
            }
            "Language" => {
                let valid = text
                    .split(',')
                    .all(|s| s.bytes().all(|c| c.is_ascii_digit()) && s.parse::<u16>().is_ok());
                (!valid).then_some(BADLANGUAGE)
            }
            _ => {
                // A category requiring additional grammar must never be
                // treated as valid solely because the field fits its width.
                log::warn!("msi!MsiViewModify: unsupported _Validation category");
                return Err(FAILED);
            }
        };
        Ok(issue)
    }
}

fn rules(schema: &MsiTable) -> impl Iterator<Item = Rule<'_>> {
    schema.rows.iter().map(|row| Rule { schema, row })
}

pub(super) fn validate(
    db: &MsiDatabase,
    table: &MsiTable,
    row: &mut [FieldVal],
    selected: &HashSet<usize>,
    mode: i32,
    issues: &mut Vec<Issue>,
) -> Result<(), u32> {
    let validation = db.tables.get("_Validation");
    for (i, (column, value)) in table.columns.iter().zip(row.iter_mut()).enumerate() {
        if mode == MSIMODIFY_VALIDATE_FIELD && !selected.contains(&i) {
            continue;
        }
        let mut issue = field(column, value).err();
        if issue.is_none() {
            if let Some(schema) = validation {
                let metadata = rules(schema).find(|rule| {
                    rule.text("Table") == Some(table.name.as_str())
                        && rule.text("Column") == Some(column.name.as_str())
                });
                issue = match metadata {
                    Some(rule) => rule.check(db, value)?,
                    None => Some(MISSINGDATA),
                };
            }
        }
        if let Some(code) = issue {
            issues.push(Issue {
                column: column.name.clone(),
                code,
            });
        }
    }
    if mode == MSIMODIFY_VALIDATE_NEW && find(table, &key(table, row)).is_some() {
        if let Some(col) = table.columns.iter().find(|c| c.is_key) {
            issues.insert(
                0,
                Issue {
                    column: col.name.clone(),
                    code: DUPLICATE,
                },
            );
        }
    }
    if !issues.is_empty() {
        return Err(ERROR_INVALID_DATA);
    }
    // Microsoft requires _Validation for the explicit validation modes.
    // Physical duplicate keys and type violations remain detectable without
    // the metadata table, as in MSI's own VALIDATE_NEW duplicate check.
    if validation.is_none() {
        return Err(FAILED);
    }
    Ok(())
}

pub(super) fn validate_delete(
    db: &MsiDatabase,
    table: &MsiTable,
    index_to_remove: usize,
    issues: &mut Vec<Issue>,
) -> Result<(), u32> {
    let existing = &table.rows[index_to_remove];
    let schema = db.tables.get("_Validation").ok_or(FAILED)?;
    for rule in rules(schema) {
        if rule.text("KeyTable") != Some(&table.name) {
            continue;
        }
        let index = rule
            .number("KeyColumn")
            .filter(|v| (1..=32).contains(v))
            .ok_or(FAILED)? as usize
            - 1;
        let target = existing.get(index).ok_or(FAILED)?;
        if *target == FieldVal::Null {
            continue;
        }
        let Some(other) = rule.text("Table").and_then(|name| db.tables.get(name)) else {
            continue;
        };
        let Some(column) = rule.text("Column").and_then(|name| other.col_index(name)) else {
            continue;
        };
        if other.rows.iter().enumerate().any(|(at, row)| {
            (other.name != table.name || at != index_to_remove) && row.get(column) == Some(target)
        }) {
            let column = &table.columns[index].name;
            if !issues.iter().any(|issue| &issue.column == column) {
                issues.push(Issue {
                    column: column.clone(),
                    code: REQUIRED,
                });
            }
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(ERROR_INVALID_DATA)
    }
}
