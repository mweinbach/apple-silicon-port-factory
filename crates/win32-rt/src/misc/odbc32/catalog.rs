// ODBC API and dispatch adapted from Wine 12.0-rc2 dlls/odbc32/{odbc32.spec,
// proxyodbc.c} and include/{sql.h,sqlext.h,sqlucode.h} (LGPL-2.1-or-later).
// Copyright (C) 1999 Xiang Li, Corel Corporation
// Copyright (C) 2017 Daniel Lehman
//! Stored routine and privilege catalogs for the built-in SQLite driver.
//! SQLite has neither stored procedures nor SQL GRANTs. Triggers, scalar
//! functions and file access modes do not identify routines or grantees.
//! Each call opens a typed, zero-row cursor even when tables exist.

use super::*;

/// Convert ODBC identifiers to *bound parameter values*. Only the leading
/// filters that the local SQL compares with LIKE need escaping. In particular,
/// SQLSpecialColumns shares the catalog/schema predicates of SQLColumns but
/// compares its table by equality. The SQLTables type list is never a name.
pub(super) fn identifier_filters(
    operation: &CatalogCall,
    args: &mut [Option<String>],
) -> Result<(), &'static str> {
    let (count, like_count) = match operation {
        CatalogCall::Tables => (3, 3),
        CatalogCall::Columns => (4, 4),
        CatalogCall::SpecialColumns(..) => (3, 2),
        CatalogCall::PrimaryKeys | CatalogCall::Statistics(..) => (3, 0),
        CatalogCall::ForeignKeys => (6, 0),
    };
    let names = args.get_mut(..count).ok_or("Missing catalog identifiers")?;
    // Only catalog qualifiers can be omitted. SQLite has no catalog names.
    for (i, value) in names.iter().enumerate() {
        let qualifier = i == 0 || (i == 3 && matches!(operation, CatalogCall::ForeignKeys));
        if !qualifier && value.is_none() {
            return Err("Required catalog identifier is null");
        }
    }
    for (i, value) in names.iter_mut().enumerate() {
        let Some(name) = value else { continue };
        name.truncate(name.trim_end_matches(' ').len());
        if let Some(quoted) = name.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            *name = quoted.replace("\"\"", "\"");
        }
        if i < like_count && name.contains(['%', '_', '\\']) {
            let mut literal = String::with_capacity(name.len());
            for ch in name.chars() {
                if matches!(ch, '%' | '_' | '\\') {
                    literal.push('\\');
                }
                literal.push(ch);
            }
            *name = literal;
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Catalog {
    ColumnPrivileges,
    TablePrivileges,
    Procedures,
    ProcedureColumns,
}

impl Catalog {
    fn columns(self, odbc2: bool) -> Vec<ColMeta> {
        let text = |name: &str| ColMeta {
            name: name.into(),
            sql_type: SQL_VARCHAR,
            col_size: match name {
                "IS_NULLABLE" | "IS_GRANTABLE" => 3,
                _ => 255,
            },
            ..ColMeta::default()
        };
        let short = |name: &str| ColMeta {
            name: name.into(),
            sql_type: SQL_SMALLINT_TYPE,
            col_size: 5,
            ..ColMeta::default()
        };
        let integer = |name: &str| ColMeta {
            name: name.into(),
            sql_type: SQL_INTEGER_TYPE,
            col_size: 10,
            ..ColMeta::default()
        };
        let mut cols = Vec::new();
        match self {
            Self::ColumnPrivileges | Self::TablePrivileges => {
                cols.extend([
                    text(if odbc2 {
                        "TABLE_QUALIFIER"
                    } else {
                        "TABLE_CAT"
                    }),
                    text(if odbc2 { "TABLE_OWNER" } else { "TABLE_SCHEM" }),
                    text("TABLE_NAME"),
                ]);
                if matches!(self, Self::ColumnPrivileges) {
                    cols.push(text("COLUMN_NAME"));
                }
                cols.extend([
                    text("GRANTOR"),
                    text("GRANTEE"),
                    text("PRIVILEGE"),
                    text("IS_GRANTABLE"),
                ]);
            }
            Self::Procedures | Self::ProcedureColumns => {
                cols.extend([
                    text(if odbc2 {
                        "PROCEDURE_QUALIFIER"
                    } else {
                        "PROCEDURE_CAT"
                    }),
                    text(if odbc2 {
                        "PROCEDURE_OWNER"
                    } else {
                        "PROCEDURE_SCHEM"
                    }),
                    text("PROCEDURE_NAME"),
                ]);
                if matches!(self, Self::Procedures) {
                    // Positions 4-6 are reserved by ODBC.
                    cols.extend([
                        short("NUM_INPUT_PARAMS"),
                        short("NUM_OUTPUT_PARAMS"),
                        short("NUM_RESULT_SETS"),
                        text("REMARKS"),
                        short("PROCEDURE_TYPE"),
                    ]);
                } else {
                    cols.extend([
                        text("COLUMN_NAME"),
                        short("COLUMN_TYPE"),
                        short("DATA_TYPE"),
                        text("TYPE_NAME"),
                        integer(if odbc2 { "PRECISION" } else { "COLUMN_SIZE" }),
                        integer(if odbc2 { "LENGTH" } else { "BUFFER_LENGTH" }),
                        short(if odbc2 { "SCALE" } else { "DECIMAL_DIGITS" }),
                        short(if odbc2 { "RADIX" } else { "NUM_PREC_RADIX" }),
                        short("NULLABLE"),
                        text("REMARKS"),
                    ]);
                    if !odbc2 {
                        cols.extend([
                            text("COLUMN_DEF"),
                            short("SQL_DATA_TYPE"),
                            short("SQL_DATETIME_SUB"),
                            integer("CHAR_OCTET_LENGTH"),
                            integer("ORDINAL_POSITION"),
                            text("IS_NULLABLE"),
                        ]);
                    }
                }
            }
        }
        cols
    }
}

fn uses_odbc2(state: &OdbcState, hstmt: SQLHANDLE) -> bool {
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get(&(hstmt as usize)) else {
        return false;
    };
    let Some(OdbcHandle::Dbc(dbc)) = state.handles.get(&stmt.dbc_id) else {
        return false;
    };
    matches!(state.handles.get(&dbc.env_id), Some(OdbcHandle::Env(env)) if env.odbc_version == SQL_OV_ODBC2)
}

unsafe fn open_catalog<T>(
    hstmt: SQLHANDLE,
    kind: Catalog,
    names: &[(*const T, SQLSMALLINT)],
) -> SQLRETURN {
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let odbc2 = uses_odbc2(&state, hstmt);
    let (stmt, db, auto, _) = match connected_statement(&mut state, hstmt) {
        Ok(parts) => parts,
        Err(rc) => return rc,
    };
    if stmt.pending.is_some() {
        return stmt.error("HY010", "Parameter input is pending");
    }
    if !stmt.cols.is_empty() {
        return stmt.error("24000", "Cursor already open");
    }
    // SQLColumnPrivileges always requires a table identifier. In identifier
    // mode the other names must also be present, except for the unsupported
    // catalog qualifier. An explicit empty schema is distinct from NULL.
    let identifiers = stmt.attrs.get(&SQL_ATTR_METADATA_ID) == Some(&1);
    if (matches!(kind, Catalog::ColumnPrivileges) && names[2].0.is_null())
        || (identifiers && names[1..].iter().any(|(name, _)| name.is_null()))
    {
        return stmt.error("HY009", "Required catalog name is null");
    }
    // No rows can match, so only pointer presence and the length contract
    // affect these calls. Avoid scanning or copying unused guest strings.
    if names
        .iter()
        .any(|&(name, len)| !name.is_null() && len < 0 && i32::from(len) != SQL_NTS)
    {
        return stmt.error("HY090", "Invalid catalog string length");
    }
    // Match the transaction boundary used by the other catalog functions.
    if !auto && winsqlite3::sqlite3_get_autocommit(db) != 0 {
        if let Err(diag) = transaction_sql(db, c"BEGIN") {
            stmt.diag.push(diag);
            return SQL_ERROR;
        }
    }
    stmt.reset_cursor();
    stmt.cols = kind.columns(odbc2);
    stmt.row_count = 0;
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLColumnPrivileges(
    hstmt: SQLHANDLE,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
    column: *const u8,
    column_len: SQLSMALLINT,
) -> SQLRETURN {
    open_catalog(
        hstmt,
        Catalog::ColumnPrivileges,
        &[
            (catalog, catalog_len),
            (schema, schema_len),
            (table, table_len),
            (column, column_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLColumnPrivilegesW(
    hstmt: SQLHANDLE,
    catalog: *const u16,
    catalog_len: SQLSMALLINT,
    schema: *const u16,
    schema_len: SQLSMALLINT,
    table: *const u16,
    table_len: SQLSMALLINT,
    column: *const u16,
    column_len: SQLSMALLINT,
) -> SQLRETURN {
    open_catalog(
        hstmt,
        Catalog::ColumnPrivileges,
        &[
            (catalog, catalog_len),
            (schema, schema_len),
            (table, table_len),
            (column, column_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLProcedureColumns(
    hstmt: SQLHANDLE,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    procedure: *const u8,
    procedure_len: SQLSMALLINT,
    column: *const u8,
    column_len: SQLSMALLINT,
) -> SQLRETURN {
    open_catalog(
        hstmt,
        Catalog::ProcedureColumns,
        &[
            (catalog, catalog_len),
            (schema, schema_len),
            (procedure, procedure_len),
            (column, column_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLProcedureColumnsW(
    hstmt: SQLHANDLE,
    catalog: *const u16,
    catalog_len: SQLSMALLINT,
    schema: *const u16,
    schema_len: SQLSMALLINT,
    procedure: *const u16,
    procedure_len: SQLSMALLINT,
    column: *const u16,
    column_len: SQLSMALLINT,
) -> SQLRETURN {
    open_catalog(
        hstmt,
        Catalog::ProcedureColumns,
        &[
            (catalog, catalog_len),
            (schema, schema_len),
            (procedure, procedure_len),
            (column, column_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLProcedures(
    hstmt: SQLHANDLE,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    procedure: *const u8,
    procedure_len: SQLSMALLINT,
) -> SQLRETURN {
    open_catalog(
        hstmt,
        Catalog::Procedures,
        &[
            (catalog, catalog_len),
            (schema, schema_len),
            (procedure, procedure_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLProceduresW(
    hstmt: SQLHANDLE,
    catalog: *const u16,
    catalog_len: SQLSMALLINT,
    schema: *const u16,
    schema_len: SQLSMALLINT,
    procedure: *const u16,
    procedure_len: SQLSMALLINT,
) -> SQLRETURN {
    open_catalog(
        hstmt,
        Catalog::Procedures,
        &[
            (catalog, catalog_len),
            (schema, schema_len),
            (procedure, procedure_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLTablePrivileges(
    hstmt: SQLHANDLE,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
) -> SQLRETURN {
    open_catalog(
        hstmt,
        Catalog::TablePrivileges,
        &[
            (catalog, catalog_len),
            (schema, schema_len),
            (table, table_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLTablePrivilegesW(
    hstmt: SQLHANDLE,
    catalog: *const u16,
    catalog_len: SQLSMALLINT,
    schema: *const u16,
    schema_len: SQLSMALLINT,
    table: *const u16,
    table_len: SQLSMALLINT,
) -> SQLRETURN {
    open_catalog(
        hstmt,
        Catalog::TablePrivileges,
        &[
            (catalog, catalog_len),
            (schema, schema_len),
            (table, table_len),
        ],
    )
}

// The explicit ANSI forms in sqlucode.h have the same ABI as the plain forms.
pub use self::{
    SQLColumnPrivileges as SQLColumnPrivilegesA, SQLProcedureColumns as SQLProcedureColumnsA,
    SQLProcedures as SQLProceduresA, SQLTablePrivileges as SQLTablePrivilegesA,
};

#[cfg(test)]
mod tests {
    use super::super::tests::{field, run, with_memory_database};
    use super::*;
    use std::ptr::{null, null_mut};

    unsafe fn check_state(stmt: SQLHANDLE, expected: &[u8; 5]) {
        let mut state = [0xa5; 6];
        assert_eq!(
            SQLGetDiagRec(
                SQL_HANDLE_STMT,
                stmt,
                1,
                state.as_mut_ptr(),
                null_mut(),
                null_mut(),
                0,
                null_mut()
            ),
            SQL_SUCCESS
        );
        assert_eq!(&state[..5], expected);
        assert_eq!(state[5], 0);
    }

    unsafe fn check_column(stmt: SQLHANDLE, index: u16, name: &str, ty: i16) {
        let mut bytes = [0xa5u8; 66];
        let wide = bytes.as_mut_ptr().add(1).cast::<u16>();
        let (mut len, mut data_type) = (-1, 0);
        assert_eq!(
            SQLDescribeColW(
                stmt,
                index,
                wide,
                32,
                &mut len,
                &mut data_type,
                null_mut(),
                null_mut(),
                null_mut()
            ),
            SQL_SUCCESS
        );
        assert_eq!(len as usize, name.len());
        for (i, unit) in name.encode_utf16().chain([0]).enumerate() {
            assert_eq!(wide.add(i).read_unaligned(), unit);
        }
        assert_eq!(data_type, ty);
        assert_eq!((bytes[0], bytes[65]), (0xa5, 0xa5));
    }

    unsafe fn check_empty(stmt: SQLHANDLE, columns: i16) {
        let mut count = -1;
        assert_eq!(SQLNumResultCols(stmt, &mut count), SQL_SUCCESS);
        assert_eq!(count, columns);
        let mut out = [0xa5u8; 10];
        let rows = out.as_mut_ptr().add(1).cast::<SQLLEN>();
        assert_eq!(SQLRowCount(stmt, rows), SQL_SUCCESS);
        assert_eq!(rows.read_unaligned(), 0);
        assert_eq!((out[0], out[9]), (0xa5, 0xa5));
        assert_eq!(SQLFetch(stmt), SQL_NO_DATA);
        assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
    }

    #[test]
    fn sqlite_uses_typed_empty_catalogs_even_with_tables_views_and_triggers() {
        unsafe {
            with_memory_database(|conn, stmt| {
                run(stmt, "CREATE TABLE events(id INTEGER)");
                run(stmt, "CREATE VIEW recent AS SELECT * FROM events");
                run(
                    stmt,
                    "CREATE TRIGGER audit AFTER INSERT ON events BEGIN SELECT 1; END",
                );
                for id in [56, 66, 67, 70] {
                    let mut supported = 0;
                    assert_eq!(SQLGetFunctions(conn, id, &mut supported), SQL_SUCCESS);
                    assert_eq!(supported, 1);
                }
                let table = b"events".as_ptr();
                let pattern = [0xa5u8, b'%', 0, 0, 0, 0xa5];
                let wide = pattern.as_ptr().add(1).cast::<u16>();
                assert_eq!(
                    SQLTablePrivilegesW(stmt, null(), 0, null(), 0, wide, SQL_NTS as i16),
                    SQL_SUCCESS
                );
                check_column(stmt, 1, "TABLE_CAT", SQL_VARCHAR);
                check_column(stmt, 4, "GRANTOR", SQL_VARCHAR);
                check_column(stmt, 7, "IS_GRANTABLE", SQL_VARCHAR);
                check_empty(stmt, 7);
                assert_eq!(
                    SQLColumnPrivilegesA(stmt, null(), 0, null(), 0, table, 6, null(), 0),
                    SQL_SUCCESS
                );
                check_column(stmt, 4, "COLUMN_NAME", SQL_VARCHAR);
                check_column(stmt, 7, "PRIVILEGE", SQL_VARCHAR);
                check_empty(stmt, 8);
                assert_eq!(
                    SQLProcedures(stmt, null(), 0, null(), 0, null(), 0),
                    SQL_SUCCESS
                );
                check_column(stmt, 3, "PROCEDURE_NAME", SQL_VARCHAR);
                check_column(stmt, 8, "PROCEDURE_TYPE", SQL_SMALLINT_TYPE);
                check_empty(stmt, 8);
                assert_eq!(
                    SQLProcedureColumnsW(stmt, null(), 0, null(), 0, wide, 1, wide, SQL_NTS as i16),
                    SQL_SUCCESS
                );
                check_column(stmt, 5, "COLUMN_TYPE", SQL_SMALLINT_TYPE);
                check_column(stmt, 8, "COLUMN_SIZE", SQL_INTEGER_TYPE);
                check_column(stmt, 11, "NUM_PREC_RADIX", SQL_SMALLINT_TYPE);
                check_column(stmt, 18, "ORDINAL_POSITION", SQL_INTEGER_TYPE);
                check_column(stmt, 19, "IS_NULLABLE", SQL_VARCHAR);
                check_empty(stmt, 19);
                run(stmt, "SELECT count(*) FROM recent");
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(field(stmt, 1), "0");
            });
        }
    }

    #[test]
    fn invalid_names_handles_and_identifier_mode_have_statement_diagnostics() {
        unsafe {
            with_memory_database(|conn, stmt| {
                let name = c"items".as_ptr().cast();
                let empty = c"".as_ptr().cast();
                assert_eq!(
                    SQLProceduresA(null_mut(), null(), 0, null(), 0, null(), 0),
                    SQL_INVALID_HANDLE
                );
                assert_eq!(
                    SQLTablePrivileges(conn, null(), 0, null(), 0, name, 5),
                    SQL_INVALID_HANDLE
                );
                assert_eq!(
                    SQLColumnPrivileges(stmt, null(), 0, null(), 0, null(), 0, null(), 0),
                    SQL_ERROR
                );
                check_state(stmt, b"HY009");
                assert_eq!(
                    SQLProcedureColumnsA(stmt, null(), 0, null(), 0, null(), 0, name, -2),
                    SQL_ERROR
                );
                check_state(stmt, b"HY090");
                assert_eq!(
                    SQLProceduresW(stmt, null(), 0, [0u16].as_ptr(), -1, null(), 0),
                    SQL_ERROR
                );
                check_state(stmt, b"HY090");
                assert_eq!(
                    SQLSetStmtAttr(stmt, SQL_ATTR_METADATA_ID, 1 as SQLPOINTER, 0),
                    SQL_SUCCESS
                );
                assert_eq!(
                    SQLTablePrivilegesA(stmt, null(), 0, null(), 0, name, 5),
                    SQL_ERROR
                );
                check_state(stmt, b"HY009");
                assert_eq!(
                    SQLProcedures(stmt, null(), 0, empty, 0, null(), 0),
                    SQL_ERROR
                );
                check_state(stmt, b"HY009");
                assert_eq!(
                    SQLProcedureColumns(stmt, null(), 0, empty, 0, name, 5, null(), 0),
                    SQL_ERROR
                );
                check_state(stmt, b"HY009");
                assert_eq!(
                    SQLColumnPrivileges(stmt, null(), 0, empty, 0, name, 5, name, SQL_NTS as i16),
                    SQL_SUCCESS
                );
                assert_eq!(
                    SQLGetDiagRec(
                        SQL_HANDLE_STMT,
                        stmt,
                        1,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        0,
                        null_mut()
                    ),
                    SQL_NO_DATA
                );
                check_empty(stmt, 8);
            });
        }
    }

    #[test]
    fn catalogs_leave_pending_input_and_open_cursors_intact_on_error() {
        unsafe {
            with_memory_database(|_, stmt| {
                let mut indicator = -2isize;
                let mut token = null_mut();
                let value = 0x3210 as SQLPOINTER;
                assert_eq!(
                    SQLBindParam(
                        stmt,
                        1,
                        SQL_C_CHAR,
                        SQL_VARCHAR,
                        8,
                        0,
                        value,
                        &mut indicator
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(
                    SQLExecDirect(stmt, c"SELECT ?".as_ptr().cast(), SQL_NTS),
                    SQL_NEED_DATA
                );
                assert_eq!(
                    SQLTablePrivileges(stmt, null(), 0, null(), 0, null(), 0),
                    SQL_ERROR
                );
                check_state(stmt, b"HY010");
                assert_eq!(SQLParamData(stmt, &mut token), SQL_NEED_DATA);
                assert_eq!(token, value);
                assert_eq!(SQLPutData(stmt, [b'x'].as_mut_ptr().cast(), 1), SQL_SUCCESS);
                assert_eq!(SQLParamData(stmt, &mut token), SQL_SUCCESS);
                assert_eq!(
                    SQLProceduresA(stmt, null(), 0, null(), 0, null(), 0),
                    SQL_ERROR
                );
                check_state(stmt, b"24000");
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(field(stmt, 1), "x");
                assert_eq!(SQLMoreResults(stmt), SQL_NO_DATA);
                assert_eq!(
                    SQLTablePrivileges(stmt, null(), 0, null(), 0, null(), 0),
                    SQL_SUCCESS
                );
                assert_eq!(
                    SQLProcedures(stmt, null(), 0, null(), 0, null(), 0),
                    SQL_ERROR
                );
                check_state(stmt, b"24000");
                check_empty(stmt, 7);
            });
        }
    }

    #[test]
    fn catalog_transaction_and_bound_column_lifetime() {
        unsafe {
            with_memory_database(|conn, stmt| {
                let in_transaction = || {
                    let state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
                    let Some(OdbcHandle::Dbc(dbc)) = state.handles.get(&(conn as usize)) else {
                        panic!("missing connection");
                    };
                    winsqlite3::sqlite3_get_autocommit(dbc.sqlite_db as SQLPOINTER) == 0
                };
                assert_eq!(
                    SQLSetConnectAttr(conn, SQL_ATTR_AUTOCOMMIT, null_mut(), 0),
                    SQL_SUCCESS
                );
                let mut bound = [0xa5u8; 6];
                let mut indicator = 72;
                assert_eq!(
                    SQLBindCol(
                        stmt,
                        1,
                        SQL_C_CHAR,
                        bound.as_mut_ptr().add(1).cast(),
                        4,
                        &mut indicator
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(
                    SQLColumnPrivileges(stmt, null(), 0, null(), 0, null(), 0, null(), 0),
                    SQL_ERROR
                );
                assert!(!in_transaction());
                assert_eq!(
                    SQLProcedures(stmt, null(), 0, null(), 0, null(), 0),
                    SQL_SUCCESS
                );
                assert!(in_transaction());
                check_empty(stmt, 8);
                assert_eq!((bound, indicator), ([0xa5; 6], 72));
                assert_eq!(SQLEndTran(SQL_HANDLE_DBC, conn, SQL_ROLLBACK), SQL_SUCCESS);
                assert!(!in_transaction());
                assert_eq!(
                    SQLSetConnectAttr(conn, SQL_ATTR_AUTOCOMMIT, 1 as SQLPOINTER, 0),
                    SQL_SUCCESS
                );
                run(stmt, "SELECT 'ok'");
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!((bound, indicator), ([0xa5, b'o', b'k', 0, 0xa5, 0xa5], 2));
                assert_eq!(SQLFreeStmt(stmt, SQL_UNBIND), SQL_SUCCESS);
            });
        }
    }

    #[test]
    fn odbc2_names_and_inherited_identifier_mode() {
        unsafe {
            let (mut env, mut conn, mut stmt) = (null_mut(), null_mut(), null_mut());
            assert_eq!(SQLAllocEnv(&mut env), SQL_SUCCESS);
            assert_eq!(
                SQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, SQL_OV_ODBC2 as SQLPOINTER, 0),
                SQL_SUCCESS
            );
            assert_eq!(SQLAllocConnect(env, &mut conn), SQL_SUCCESS);
            assert_eq!(
                SQLDriverConnect(
                    conn,
                    null_mut(),
                    c"Driver={SQLite3 ODBC Driver};Database=:memory:;"
                        .as_ptr()
                        .cast(),
                    SQL_NTS as i16,
                    null_mut(),
                    0,
                    null_mut(),
                    0
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLSetConnectAttr(conn, SQL_ATTR_METADATA_ID, 1 as SQLPOINTER, 0),
                SQL_SUCCESS
            );
            assert_eq!(SQLAllocStmt(conn, &mut stmt), SQL_SUCCESS);
            let name = b"f".as_ptr();
            assert_eq!(
                SQLProcedureColumns(stmt, null(), 0, null(), 0, name, 1, name, 1),
                SQL_ERROR
            );
            check_state(stmt, b"HY009");
            assert_eq!(
                SQLProcedureColumns(stmt, null(), 0, name, 0, name, 1, name, 1),
                SQL_SUCCESS
            );
            check_column(stmt, 1, "PROCEDURE_QUALIFIER", SQL_VARCHAR);
            check_column(stmt, 2, "PROCEDURE_OWNER", SQL_VARCHAR);
            check_column(stmt, 8, "PRECISION", SQL_INTEGER_TYPE);
            check_column(stmt, 10, "SCALE", SQL_SMALLINT_TYPE);
            check_empty(stmt, 13);
            assert_eq!(
                SQLTablePrivilegesA(stmt, null(), 0, name, 0, name, 1),
                SQL_SUCCESS
            );
            check_column(stmt, 1, "TABLE_QUALIFIER", SQL_VARCHAR);
            check_column(stmt, 2, "TABLE_OWNER", SQL_VARCHAR);
            check_empty(stmt, 7);
            assert_eq!(SQLDisconnect(conn), SQL_SUCCESS);
            assert_eq!(SQLProcedures(stmt, null(), 0, name, 0, name, 1), SQL_INVALID_HANDLE);
            assert_eq!(SQLFreeStmt(stmt, SQL_DROP), SQL_INVALID_HANDLE);
            assert_eq!(SQLFreeConnect(conn), SQL_SUCCESS);
            assert_eq!(SQLFreeEnv(env), SQL_SUCCESS);
        }
    }

    unsafe fn check_one(stmt: SQLHANDLE, column: u16, expected: &str) {
        assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
        assert_eq!(field(stmt, column), expected);
        assert_eq!(SQLFetch(stmt), SQL_NO_DATA);
        assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
    }

    #[test]
    fn inherited_identifier_mode_matches_literal_table_and_column_names() {
        unsafe {
            with_memory_database(|conn, original| {
                run(
                    original,
                    r#"CREATE TABLE "a_b%\c" ("q""_% " TEXT, "q""XY " TEXT, "q""_%" TEXT)"#,
                );
                run(original, r#"CREATE TABLE "axb9\c" (id INTEGER)"#);
                run(original, r#"CREATE TABLE "a_b%c" (id INTEGER)"#);
                assert_eq!(
                    SQLSetConnectAttr(conn, SQL_ATTR_METADATA_ID, 1 as SQLPOINTER, 0),
                    SQL_SUCCESS
                );
                let mut stmt = null_mut();
                assert_eq!(SQLAllocStmt(conn, &mut stmt), SQL_SUCCESS);
                let nts = SQL_NTS as i16;
                let table = cr#""a_b%\c"   "#.as_ptr().cast();
                let schema = c"".as_ptr().cast();
                let types = c"'VIEW','TABLE'".as_ptr().cast();
                assert_eq!(
                    SQLTables(stmt, null(), 0, null(), 0, table, nts, types, nts),
                    SQL_ERROR
                );
                check_state(stmt, b"HY009");
                assert_eq!(
                    SQLTables(stmt, null(), 0, schema, 0, table, nts, types, nts),
                    SQL_SUCCESS
                );
                check_one(stmt, 3, r"a_b%\c");
                // No schema is named "%", and the type list stays a list.
                assert_eq!(
                    SQLTables(stmt, null(), 0, b"%".as_ptr(), 1, table, nts, null(), 0),
                    SQL_SUCCESS
                );
                check_empty(stmt, 5);
                assert_eq!(
                    SQLTables(stmt, null(), 0, schema, 0, table, nts, b"VIEW".as_ptr(), 4),
                    SQL_SUCCESS
                );
                check_empty(stmt, 5);
                assert_eq!(
                    SQLColumns(stmt, null(), 0, schema, 0, table, nts, null(), 0),
                    SQL_ERROR
                );
                check_state(stmt, b"HY009");
                // Unquoted trailing spaces are trimmed. Blanks inside the
                // delimiter pair are significant, and doubled quotes collapse.
                let tbl: Vec<_> = r"a_b%\c   ".encode_utf16().collect();
                let col: Vec<_> = r#""q""_% "  "#.encode_utf16().collect();
                assert_eq!(
                    SQLColumnsW(
                        stmt,
                        null(),
                        0,
                        [0u16].as_ptr(),
                        0,
                        tbl.as_ptr(),
                        tbl.len() as i16,
                        col.as_ptr(),
                        col.len() as i16
                    ),
                    SQL_SUCCESS
                );
                check_one(stmt, 4, "q\"_% ");
                assert_eq!(SQLFreeStmt(stmt, SQL_DROP), SQL_SUCCESS);
                // A prior statement retains its search-pattern setting.
                assert_eq!(
                    SQLTables(original, null(), 0, null(), 0, b"a%".as_ptr(), 2, null(), 0),
                    SQL_SUCCESS
                );
                let mut count = 0;
                assert_eq!(SQLRowCount(original, &mut count), SQL_SUCCESS);
                assert_eq!(count, 3);
            });
        }
    }

    #[test]
    fn identifier_mode_preserves_equality_comparisons_for_keys_and_indexes() {
        unsafe {
            with_memory_database(|_, stmt| {
                run(stmt, r#"CREATE TABLE "p_%" (id INTEGER PRIMARY KEY)"#);
                run(stmt, r#"CREATE UNIQUE INDEX ix ON "p_%"(id)"#);
                run(
                    stmt,
                    r#"CREATE TABLE "child_%" (ref INTEGER REFERENCES "p_%"(id))"#,
                );
                assert_eq!(
                    SQLSetStmtAttr(stmt, SQL_ATTR_METADATA_ID, 1 as SQLPOINTER, 0),
                    SQL_SUCCESS
                );
                let parent = cr#""p_%""#.as_ptr().cast();
                let child = c"child_% ".as_ptr().cast();
                let schema = c"".as_ptr().cast();
                let nts = SQL_NTS as i16;
                assert_eq!(
                    SQLPrimaryKeys(stmt, null(), 0, schema, 0, parent, nts),
                    SQL_SUCCESS
                );
                check_one(stmt, 4, "id");
                assert_eq!(
                    SQLStatistics(stmt, null(), 0, schema, 0, parent, nts, 0, 0),
                    SQL_SUCCESS
                );
                check_one(stmt, 6, "ix");
                assert_eq!(
                    SQLSpecialColumns(stmt, 1, null(), 0, schema, 0, parent, nts, 2, 1),
                    SQL_SUCCESS
                );
                check_one(stmt, 2, "id");
                assert_eq!(
                    SQLForeignKeys(
                        stmt,
                        null(),
                        0,
                        schema,
                        0,
                        parent,
                        nts,
                        null(),
                        0,
                        null(),
                        0,
                        child,
                        nts
                    ),
                    SQL_ERROR
                );
                check_state(stmt, b"HY009");
                assert_eq!(
                    SQLForeignKeys(
                        stmt,
                        null(),
                        0,
                        schema,
                        0,
                        null(),
                        0,
                        null(),
                        0,
                        schema,
                        0,
                        child,
                        nts
                    ),
                    SQL_ERROR
                );
                check_state(stmt, b"HY009");
                assert_eq!(
                    SQLForeignKeys(
                        stmt,
                        null(),
                        0,
                        schema,
                        0,
                        parent,
                        nts,
                        null(),
                        0,
                        schema,
                        0,
                        child,
                        nts
                    ),
                    SQL_SUCCESS
                );
                check_one(stmt, 7, "child_%");
            });
        }
    }

    #[test]
    fn catalog_entry_points_have_typed_names_and_fixed_ordinals() {
        type Three<T> =
            unsafe extern "win64" fn(SQLHANDLE, *const T, i16, *const T, i16, *const T, i16) -> i16;
        type Four<T> = unsafe extern "win64" fn(
            SQLHANDLE,
            *const T,
            i16,
            *const T,
            i16,
            *const T,
            i16,
            *const T,
            i16,
        ) -> i16;
        macro_rules! check {
            ($name:ident, $ordinal:literal, $ty:ty) => {{
                let _: $ty = $name;
                let addr = crate::lookup("odbc32.dll", stringify!($name)).unwrap();
                assert_eq!(crate::lookup_ordinal("odbc32.dll", $ordinal), Some(addr));
            }};
        }
        check!(SQLColumnPrivileges, 56, Four<u8>);
        check!(SQLColumnPrivilegesW, 156, Four<u16>);
        check!(SQLColumnPrivilegesA, 256, Four<u8>);
        check!(SQLProcedureColumns, 66, Four<u8>);
        check!(SQLProcedureColumnsW, 166, Four<u16>);
        check!(SQLProcedureColumnsA, 266, Four<u8>);
        check!(SQLProcedures, 67, Three<u8>);
        check!(SQLProceduresW, 167, Three<u16>);
        check!(SQLProceduresA, 267, Three<u8>);
        check!(SQLTablePrivileges, 70, Three<u8>);
        check!(SQLTablePrivilegesW, 170, Three<u16>);
        check!(SQLTablePrivilegesA, 270, Three<u8>);
    }
}
