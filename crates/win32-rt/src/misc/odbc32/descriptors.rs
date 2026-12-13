// ODBC ABI and constants from Wine 12.0-rc2 include/{sql.h,sqlext.h,sqltypes.h}.
// Copyright 1999 Xiang Li, Corel Corporation. SPDX-License-Identifier: LGPL-2.1-or-later
//! Microsoft ODBC 3.x SQLSetStmtAttr, SQLCopyDesc and SQLFreeHandle.
//! Each statement owns one ARD, APD, IRD and IPD. An explicit application
//! descriptor can be shared, but never replaces the statement's ownership
//! of its four original descriptors.

use super::*;

pub(super) const SQL_ATTR_IMP_ROW_DESC: i32 = 10012;
pub(super) const SQL_ATTR_IMP_PARAM_DESC: i32 = 10013;
pub(super) const SQL_ATTR_ROW_OPERATION_PTR: i32 = 24;
pub(super) const SQL_ATTR_ENABLE_AUTO_IPD: i32 = 15;
pub(super) const SQL_DESC_PARAMETER_TYPE: i16 = 33;
pub(super) const SQL_DESC_NUM_PREC_RADIX: i16 = 32;

#[derive(Clone, Copy)]
pub(super) struct Automatic {
    pub(super) statement: usize,
    pub(super) role: i32,
}

const ROLES: [i32; 4] = [
    SQL_ATTR_APP_ROW_DESC,
    SQL_ATTR_APP_PARAM_DESC,
    SQL_ATTR_IMP_ROW_DESC,
    SQL_ATTR_IMP_PARAM_DESC,
];

impl StmtHandle {
    pub(super) fn active(&self, role: i32) -> usize {
        debug_assert!(ROLES.contains(&role));
        self.attrs
            .get(&role)
            .copied()
            .unwrap_or_else(|| self.automatic[(role - SQL_ATTR_APP_ROW_DESC) as usize])
    }
}

pub(super) fn allocate(state: &mut OdbcState, statement: usize, dbc_id: usize) {
    let handles = ROLES.map(|role| {
        state.alloc(OdbcHandle::Desc(DescHandle {
            dbc_id,
            automatic: Some(Automatic { statement, role }),
            cached_version: None,
            data: DescriptorData::default(),
            diag: Vec::new(),
        })) as usize
    });
    if let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&statement) {
        stmt.automatic = handles;
    }
}

pub(super) fn assign(
    state: &mut OdbcState,
    statement: usize,
    role: i32,
    requested: usize,
) -> SQLRETURN {
    let owner = match state.handles.get(&requested) {
        Some(OdbcHandle::Desc(desc)) => Some((desc.dbc_id, desc.automatic)),
        _ => None,
    };
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&statement) else {
        return SQL_INVALID_HANDLE;
    };
    if matches!(role, SQL_ATTR_IMP_ROW_DESC | SQL_ATTR_IMP_PARAM_DESC) {
        return stmt.error("HY017", "Cannot replace an implementation descriptor");
    }
    if requested == 0 || requested == stmt.automatic[(role - SQL_ATTR_APP_ROW_DESC) as usize] {
        stmt.attrs.remove(&role);
        return SQL_SUCCESS;
    }
    match owner {
        Some((_, Some(_))) => stmt.error("HY017", "Cannot share an automatic descriptor"),
        Some((dbc, None)) if dbc == stmt.dbc_id => {
            stmt.attrs.insert(role, requested);
            SQL_SUCCESS
        }
        _ => stmt.error(
            "HY024",
            "Invalid application descriptor for this connection",
        ),
    }
}

// SQLSetStmtAttr and SQLSetDescField change the same header fields. The
// driver reads each header once when capturing a rowset or parameter batch.
pub(super) fn header_for(attribute: i32) -> Option<(i32, i16)> {
    Some(match attribute {
        SQL_ATTR_PARAM_BIND_OFFSET_PTR => (SQL_ATTR_APP_PARAM_DESC, SQL_DESC_BIND_OFFSET_PTR),
        SQL_ATTR_PARAM_BIND_TYPE => (SQL_ATTR_APP_PARAM_DESC, SQL_DESC_BIND_TYPE),
        SQL_ATTR_PARAM_OPERATION_PTR => (SQL_ATTR_APP_PARAM_DESC, SQL_DESC_ARRAY_STATUS_PTR),
        SQL_ATTR_PARAMSET_SIZE => (SQL_ATTR_APP_PARAM_DESC, SQL_DESC_ARRAY_SIZE),
        input::SQL_ATTR_PARAM_STATUS_PTR => (SQL_ATTR_IMP_PARAM_DESC, SQL_DESC_ARRAY_STATUS_PTR),
        SQL_ATTR_PARAMS_PROCESSED_PTR => (SQL_ATTR_IMP_PARAM_DESC, SQL_DESC_ROWS_PROCESSED_PTR),
        SQL_ATTR_ROW_BIND_OFFSET_PTR => (SQL_ATTR_APP_ROW_DESC, SQL_DESC_BIND_OFFSET_PTR),
        SQL_ATTR_ROW_BIND_TYPE => (SQL_ATTR_APP_ROW_DESC, SQL_DESC_BIND_TYPE),
        SQL_ATTR_ROW_OPERATION_PTR => (SQL_ATTR_APP_ROW_DESC, SQL_DESC_ARRAY_STATUS_PTR),
        SQL_ATTR_ROW_ARRAY_SIZE => (SQL_ATTR_APP_ROW_DESC, SQL_DESC_ARRAY_SIZE),
        rowset::SQL_ATTR_ROW_STATUS_PTR => (SQL_ATTR_IMP_ROW_DESC, SQL_DESC_ARRAY_STATUS_PTR),
        rowset::SQL_ATTR_ROWS_FETCHED_PTR => (SQL_ATTR_IMP_ROW_DESC, SQL_DESC_ROWS_PROCESSED_PTR),
        _ => return None,
    })
}

impl DescriptorData {
    pub(super) fn header(&self, field: i16) -> usize {
        match field {
            SQL_DESC_ARRAY_SIZE => self.array_size.max(1),
            SQL_DESC_BIND_TYPE => self.bind_type,
            SQL_DESC_BIND_OFFSET_PTR => self.bind_offset_ptr,
            SQL_DESC_ARRAY_STATUS_PTR => self.array_status_ptr,
            SQL_DESC_ROWS_PROCESSED_PTR => self.rows_processed_ptr,
            _ => unreachable!(),
        }
    }

    pub(super) fn set_header(&mut self, field: i16, value: usize) {
        match field {
            SQL_DESC_ARRAY_SIZE => self.array_size = value,
            SQL_DESC_BIND_TYPE => self.bind_type = value,
            SQL_DESC_BIND_OFFSET_PTR => self.bind_offset_ptr = value,
            SQL_DESC_ARRAY_STATUS_PTR => self.array_status_ptr = value,
            SQL_DESC_ROWS_PROCESSED_PTR => self.rows_processed_ptr = value,
            _ => unreachable!(),
        }
    }
}

fn record_field(field: i16) -> bool {
    !matches!(
        field,
        SQL_DESC_COUNT
            | SQL_DESC_ALLOC_TYPE
            | SQL_DESC_ARRAY_SIZE
            | SQL_DESC_ARRAY_STATUS_PTR
            | SQL_DESC_BIND_OFFSET_PTR
            | SQL_DESC_BIND_TYPE
            | SQL_DESC_ROWS_PROCESSED_PTR
    )
}

// The driver manager rejects changes to a shared descriptor even if a
// different statement is the one waiting for SQLParamData/SQLPutData.
pub(super) fn pending(state: &OdbcState, id: usize) -> bool {
    match state.handles.get(&id) {
        Some(OdbcHandle::Desc(DescHandle { automatic: Some(owner), .. })) => {
            matches!(state.handles.get(&owner.statement), Some(OdbcHandle::Stmt(s)) if s.pending.is_some())
        }
        Some(OdbcHandle::Desc(_)) => state.handles.values().any(|item| {
            matches!(item, OdbcHandle::Stmt(s) if s.pending.is_some()
                && (s.active(SQL_ATTR_APP_ROW_DESC) == id || s.active(SQL_ATTR_APP_PARAM_DESC) == id))
        }),
        _ => false,
    }
}

// SQLSetDescField, "Header Fields" and "Record Fields". Unassociated
// explicit descriptors support both application roles.
fn valid_field(role: i32, field: i16, writing: bool) -> bool {
    let implementation = matches!(role, SQL_ATTR_IMP_ROW_DESC | SQL_ATTR_IMP_PARAM_DESC);
    match field {
        SQL_DESC_ARRAY_SIZE
        | SQL_DESC_BIND_TYPE
        | SQL_DESC_BIND_OFFSET_PTR
        | SQL_DESC_INDICATOR_PTR
        | SQL_DESC_OCTET_LENGTH_PTR => !implementation,
        SQL_DESC_ROWS_PROCESSED_PTR | SQL_DESC_NULLABLE => implementation,
        SQL_DESC_PARAMETER_TYPE => role == SQL_ATTR_IMP_PARAM_DESC,
        SQL_DESC_NAME | SQL_DESC_UNNAMED => {
            role == SQL_ATTR_IMP_PARAM_DESC || (!writing && role == SQL_ATTR_IMP_ROW_DESC)
        }
        SQL_DESC_DATA_PTR => !implementation || (role == SQL_ATTR_IMP_PARAM_DESC && writing),
        6 | 10 | 15..=18 | 22 | 23 => role == SQL_ATTR_IMP_ROW_DESC,
        14 => implementation,
        _ => true,
    }
}

fn fail<T>(state: &mut OdbcState, id: usize, code: &str, message: &str) -> Result<T, SQLRETURN> {
    match state.handles.get_mut(&id) {
        Some(OdbcHandle::Desc(desc)) => Err(desc_error(desc, code, message)),
        _ => Err(SQL_INVALID_HANDLE),
    }
}

// Record access and SQL_DESC_COUNT on the IRD may cause a prepare for
// metadata. No SQL is stepped. Preserve the statement's own diagnostics.
unsafe fn refresh(state: &mut OdbcState, id: usize, owner: Automatic) -> Result<(), SQLRETURN> {
    let Some(OdbcHandle::Desc(desc)) = state.handles.get(&id) else {
        return Err(SQL_INVALID_HANDLE);
    };
    let cached = desc.cached_version;
    let Some(OdbcHandle::Dbc(dbc)) = state.handles.get(&desc.dbc_id) else {
        return Err(SQL_INVALID_HANDLE);
    };
    let db = dbc.sqlite_db as *mut c_void;
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&owner.statement) else {
        return Err(SQL_INVALID_HANDLE);
    };
    if stmt.pending.is_some() {
        return fail(state, id, "HY010", "Parameter input is pending");
    }
    if cached == Some(stmt.metadata_version) {
        return Ok(());
    }
    if db.is_null()
        || (stmt.prepared_sql.is_none()
            && stmt.last_direct.is_none()
            && stmt.cols.is_empty()
            && stmt.row_count < 0)
    {
        return fail(state, id, "HY007", "No prepared or executed statement");
    }
    let saved = std::mem::take(&mut stmt.diag);
    let result = stmt.metadata_count(db);
    let diagnostics = std::mem::replace(&mut stmt.diag, saved);
    if let Err(rc) = result {
        if let Some(OdbcHandle::Desc(desc)) = state.handles.get_mut(&id) {
            desc.diag = diagnostics;
        }
        return Err(rc);
    }
    let records = stmt
        .prepared_columns
        .as_deref()
        .unwrap_or(&stmt.cols)
        .iter()
        .map(DescRecord::column)
        .collect();
    let bookmark = stmt.column_meta(0).map(DescRecord::column);
    let version = stmt.metadata_version;
    let Some(OdbcHandle::Desc(desc)) = state.handles.get_mut(&id) else {
        return Err(SQL_INVALID_HANDLE);
    };
    desc.data.records = records;
    desc.data.bookmark = bookmark;
    desc.cached_version = Some(version);
    Ok(())
}

// A None field designates the whole record for SQLGet/SetDescRec.
pub(super) unsafe fn access(
    state: &mut OdbcState,
    id: usize,
    number: i16,
    field: Option<i16>,
    writing: bool,
) -> Result<&mut DescHandle, SQLRETURN> {
    let Some(OdbcHandle::Desc(desc)) = state.handles.get_mut(&id) else {
        return Err(SQL_INVALID_HANDLE);
    };
    desc.diag.clear();
    let record = field.is_none_or(record_field);
    let owner = desc.automatic;
    if pending(state, id) {
        return fail(
            state,
            id,
            "HY010",
            "Descriptor is in use by pending parameter input",
        );
    }
    if let Some(owner) = owner {
        if owner.role == SQL_ATTR_IMP_ROW_DESC
            && writing
            && !matches!(
                field,
                Some(SQL_DESC_ARRAY_STATUS_PTR | SQL_DESC_ROWS_PROCESSED_PTR)
            )
        {
            return fail(
                state,
                id,
                "HY016",
                "Cannot change an implementation row descriptor",
            );
        }
        if record && number == 0 {
            let allow = matches!(owner.role, SQL_ATTR_APP_ROW_DESC | SQL_ATTR_IMP_ROW_DESC)
                && matches!(state.handles.get(&owner.statement), Some(OdbcHandle::Stmt(s)) if s.bookmarks_enabled());
            if !allow {
                return fail(state, id, "07009", "Invalid bookmark descriptor index");
            }
        }
        if field.is_some_and(|f| !valid_field(owner.role, f, writing)) {
            return fail(
                state,
                id,
                "HY091",
                "Field does not apply to this descriptor",
            );
        }
        if owner.role == SQL_ATTR_IMP_ROW_DESC && (record || field == Some(SQL_DESC_COUNT)) {
            refresh(state, id, owner)?;
        }
    }
    let Some(OdbcHandle::Desc(desc)) = state.handles.get_mut(&id) else {
        return Err(SQL_INVALID_HANDLE);
    };
    Ok(desc)
}

impl DescRecord {
    pub(super) fn application() -> Self {
        Self {
            data_type: SQL_C_DEFAULT,
            ..Self::default()
        }
    }

    pub(super) fn column(meta: &ColMeta) -> Self {
        let mut record = Self::default();
        record.set_sql_type(meta.sql_type, meta.col_size, 0);
        record.name.clone_from(&meta.name);
        record.base_column.clone_from(&meta.base_column);
        record.base_table.clone_from(&meta.base_table);
        record
    }

    pub(super) fn set_sql_type(&mut self, kind: i16, size: usize, scale: i16) {
        self.set_concise_type(kind);
        self.length = size;
        self.octets = match kind {
            SQL_INTEGER_TYPE | SQL_REAL => 4,
            SQL_SMALLINT_TYPE => 2,
            SQL_BIGINT | SQL_DOUBLE => 8,
            SQL_WCHAR | SQL_WVARCHAR => size.saturating_mul(2).min(isize::MAX as usize) as isize,
            _ => size.min(isize::MAX as usize) as isize,
        };
        self.precision = match kind {
            SQL_INTEGER_TYPE => 10,
            SQL_SMALLINT_TYPE => 5,
            SQL_DOUBLE => 53,
            SQL_REAL => 24,
            SQL_BIGINT => 19,
            2 | 3 => size.min(i16::MAX as usize) as i16, // SQL_NUMERIC, SQL_DECIMAL
            _ => 0,
        };
        self.radix = match kind {
            SQL_DOUBLE | SQL_REAL => 2,
            2 | 3 | SQL_SMALLINT_TYPE | SQL_INTEGER_TYPE | SQL_BIGINT => 10,
            _ => 0,
        };
        self.scale = scale;
    }
}

pub(super) fn type_name(kind: i16) -> &'static str {
    match kind {
        SQL_INTEGER_TYPE => "INTEGER",
        SQL_SMALLINT_TYPE => "SMALLINT",
        SQL_BIGINT => "BIGINT",
        SQL_DOUBLE => "DOUBLE",
        SQL_REAL => "REAL",
        SQL_VARBINARY => "BLOB",
        SQL_BINARY => "BINARY",
        SQL_WVARCHAR => "WVARCHAR",
        SQL_WCHAR => "WCHAR",
        SQL_VARCHAR => "VARCHAR",
        1 => "CHAR",
        2 => "NUMERIC",
        3 => "DECIMAL",
        _ => "",
    }
}

pub(super) fn check_binding(
    state: &mut OdbcState,
    statement: usize,
    id: usize,
) -> Result<(), SQLRETURN> {
    if pending(state, id) {
        let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&statement) else {
            return Err(SQL_INVALID_HANDLE);
        };
        return Err(stmt.error("HY010", "Shared descriptor has pending parameter input"));
    }
    Ok(())
}

pub(super) fn valid_attribute(attribute: i32) -> Result<(), &'static str> {
    match attribute {
        SQL_ATTR_APP_ROW_DESC..=SQL_ATTR_IMP_PARAM_DESC
        | SQL_ATTR_METADATA_ID
        | SQL_ATTR_CONCURRENCY
        | SQL_ATTR_CURSOR_TYPE
        | SQL_ATTR_RETRIEVE_DATA
        | SQL_ATTR_USE_BOOKMARKS
        | SQL_ROWSET_SIZE
        | SQL_ATTR_ENABLE_AUTO_IPD
        | SQL_MAX_ROWS
        | SQL_ROW_NUMBER
        | rowset::SQL_ATTR_FETCH_BOOKMARK_PTR => Ok(()),
        _ if header_for(attribute).is_some() => Ok(()),
        -2..=0 | 2..=4 | 8 | 10 | 13 | 29 | 30 => Err("HYC00"),
        _ => Err("HY092"),
    }
}

pub(super) unsafe fn read_name(
    input: *const u8,
    bytes: i32,
    wide: bool,
) -> Result<String, DiagRecord> {
    let invalid = || DiagRecord::new("HY090", 0, "Invalid descriptor name length");
    let bad_buffer = || DiagRecord::new("HY009", 0, "Inaccessible descriptor name");
    if input.is_null() {
        return Err(bad_buffer());
    }
    let unit = if wide { 2 } else { 1 };
    let limit = i16::MAX as usize * unit;
    let n = if bytes == SQL_NTS {
        parameters::terminated_bytes(input, wide, limit)?.ok_or_else(invalid)?
    } else {
        let n = usize::try_from(bytes).map_err(|_| invalid())?;
        if n > limit || n % unit != 0 {
            return Err(invalid());
        }
        if crate::kernel32::memory::inaccessible(input as usize, n, false).is_some() {
            return Err(bad_buffer());
        }
        n
    };
    Ok(if wide {
        read_sql_str_w(input.cast(), (n / 2) as i32)
    } else {
        read_sql_str_a(input, n as i32)
    })
}

// SQLGetDescField uses each field's declared width. In particular
// SQL_DESC_BIND_TYPE is SQLINTEGER, while SQL_ATTR_ROW_BIND_TYPE is SQLULEN.
// See Microsoft ODBC 64-Bit Information, "SQLGetDescField".
enum Value<'a> {
    Small(i16),
    Integer(i32),
    Word(usize),
    Text(&'a str),
}

fn value(desc: &DescHandle, number: i16, field: i16) -> Result<Value<'_>, SQLRETURN> {
    use Value::*;
    let data = &desc.data;
    match field {
        SQL_DESC_COUNT => return Ok(Small(data.records.len() as i16)),
        SQL_DESC_ALLOC_TYPE => return Ok(Small(if desc.automatic.is_some() { 1 } else { 2 })),
        SQL_DESC_BIND_TYPE => return Ok(Integer(data.bind_type as i32)),
        SQL_DESC_ARRAY_SIZE
        | SQL_DESC_ARRAY_STATUS_PTR
        | SQL_DESC_BIND_OFFSET_PTR
        | SQL_DESC_ROWS_PROCESSED_PTR => return Ok(Word(data.header(field))),
        _ => {}
    }
    let rec = data.record(number as usize).ok_or(SQL_NO_DATA)?;
    Ok(match field {
        SQL_DESC_NAME | 18 => Text(&rec.name), // SQL_DESC_LABEL
        14 => Text(type_name(rec.concise_type())),
        15 | 23 => Text(&rec.base_table),
        16 | 17 => Text(""), // no schema or catalog on the local driver
        22 => Text(&rec.base_column),
        6 | SQL_DESC_LENGTH => Word(rec.length),
        10 => Small(0), // SQL_ATTR_READONLY
        SQL_DESC_OCTET_LENGTH => Word(rec.octets as usize),
        SQL_DESC_OCTET_LENGTH_PTR => Word(rec.length_ptr),
        SQL_DESC_INDICATOR_PTR => Word(rec.indicator_ptr),
        SQL_DESC_DATA_PTR => Word(rec.data_ptr),
        SQL_DESC_TYPE => Small(rec.data_type),
        SQL_DESC_CONCISE_TYPE => Small(rec.concise_type()),
        SQL_DESC_PRECISION => Small(rec.precision),
        SQL_DESC_SCALE => Small(rec.scale),
        SQL_DESC_DATETIME_INTERVAL_CODE => Small(rec.subtype),
        SQL_DESC_NULLABLE => Small(if number == 0 { 0 } else { SQL_NULLABLE_UNKNOWN }),
        SQL_DESC_UNNAMED => Small(i16::from(rec.name.is_empty())),
        SQL_DESC_NUM_PREC_RADIX => Integer(rec.radix),
        SQL_DESC_PARAMETER_TYPE => Small(rec.parameter_type.max(1)),
        _ => return Err(SQL_ERROR),
    })
}

pub(super) unsafe fn get(
    desc: &mut DescHandle,
    number: i16,
    field: i16,
    output: *mut c_void,
    capacity: i32,
    length: *mut i32,
    wide: bool,
) -> SQLRETURN {
    if record_field(field) && number < 0 {
        return desc_error(desc, "07009", "Invalid descriptor index");
    }
    let value = match value(desc, number, field) {
        Ok(v) => v,
        Err(SQL_NO_DATA) => return SQL_NO_DATA,
        Err(_) => return desc_error(desc, "HY091", "Invalid descriptor field"),
    };
    let size = match value {
        Value::Small(_) => 2,
        Value::Integer(_) => 4,
        Value::Word(_) => size_of::<usize>(),
        Value::Text(s) => {
            if capacity < 0 {
                return desc_error(desc, "HY090", "Invalid descriptor buffer length");
            }
            if !metadata::writable(output as usize, capacity as usize)
                || !metadata::writable(length as usize, size_of::<i32>())
            {
                return desc_error(desc, "HY009", "Inaccessible descriptor text output");
            }
            let (truncated, bytes) = if wide {
                let (tr, n) = write_sql_str_w(s, output.cast(), capacity / 2);
                (tr, n * 2)
            } else {
                write_sql_str_a(s, output.cast(), capacity)
            };
            if !length.is_null() {
                length.write_unaligned(bytes.min(i32::MAX as usize) as i32);
            }
            if truncated && !output.is_null() {
                desc.diag
                    .push(DiagRecord::new("01004", 0, "Descriptor text truncated"));
                return SQL_SUCCESS_WITH_INFO;
            }
            return SQL_SUCCESS;
        }
    };
    if !metadata::writable(output as usize, size) || !metadata::writable(length as usize, 4) {
        return desc_error(desc, "HY009", "Inaccessible descriptor field output");
    }
    if !length.is_null() {
        length.write_unaligned(size as i32);
    }
    if output.is_null() {
        return SQL_SUCCESS;
    }
    match value {
        Value::Small(v) => output.cast::<i16>().write_unaligned(v),
        Value::Integer(v) => output.cast::<i32>().write_unaligned(v),
        Value::Word(v) => output.cast::<usize>().write_unaligned(v),
        Value::Text(_) => unreachable!(),
    }
    SQL_SUCCESS
}

#[cfg(test)]
mod tests;
