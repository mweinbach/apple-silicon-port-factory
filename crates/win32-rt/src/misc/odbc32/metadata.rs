// ABI from Wine 12.0-rc2 include/{sql.h,sqlext.h} and dlls/odbc32/proxyodbc.c.
// Copyright 1999 Xiang Li, Corel Corporation. LGPL-2.1-or-later.
//! ODBC permits describing a prepared result before any parameter is bound.
//! Keep this metadata separate from an open cursor. The SQLite statement
//! used to describe it is finalized without ever stepping application SQL.

use super::*;

// SQLColumns, SQLDescribeParam and SQLDescribeCol use the same local driver
// mapping for declared SQLite columns. A result expression with no declared
// type uses the driver's variable-length text representation.
pub(super) fn declared_type(ty: &str) -> (SQLSMALLINT, SQLULEN) {
    if ty.contains("INT") {
        (SQL_INTEGER_TYPE, 10)
    } else if ty.contains("BLOB") || ty.contains("BIN") || ty.is_empty() {
        (SQL_VARBINARY, 4096)
    } else if ty.contains("REAL") || ty.contains("FLOA") || ty.contains("DOUB") {
        (SQL_DOUBLE, 15)
    } else {
        let width = ty.split_once('(').and_then(|(_, tail)| {
            tail.split([',', ')'])
                .next()?
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|&v| v > 0)
        });
        (SQL_VARCHAR, width.unwrap_or(255))
    }
}

unsafe fn text(ptr: *const std::ffi::c_char) -> Option<String> {
    (!ptr.is_null()).then(|| CStr::from_ptr(ptr).to_string_lossy().into_owned())
}

pub(super) unsafe fn columns(native: *mut c_void, catalog: bool) -> Vec<ColMeta> {
    let count = winsqlite3::sqlite3_column_count(native).max(0);
    (0..count)
        .map(|index| {
            let name = text(winsqlite3::sqlite3_column_name(native, index))
                .unwrap_or_else(|| format!("col{}", index + 1));
            if catalog {
                let (sql_type, col_size) = catalog_column_type(&name, count as usize);
                return ColMeta {
                    name,
                    sql_type,
                    col_size,
                    ..ColMeta::default()
                };
            }
            let (sql_type, col_size) = text(winsqlite3::sqlite3_column_decltype(native, index))
                .map(|decl| declared_type(&decl.to_ascii_uppercase()))
                .unwrap_or((SQL_VARCHAR, 255));
            // SQLite returns null for computed expressions and for providers
            // built without SQLITE_ENABLE_COLUMN_METADATA.
            let base_column =
                text(winsqlite3::sqlite3_column_origin_name(native, index)).unwrap_or_default();
            let base_table =
                text(winsqlite3::sqlite3_column_table_name(native, index)).unwrap_or_default();
            ColMeta {
                name,
                sql_type,
                col_size,
                base_column,
                base_table,
            }
        })
        .collect()
}

impl StmtHandle {
    pub(super) unsafe fn metadata_count(&mut self, db: *mut c_void) -> Result<usize, SQLRETURN> {
        if self.pending.is_some() {
            return Err(self.error("HY010", "Parameter input is pending"));
        }
        if !self.cols.is_empty() || self.row_count >= 0 || self.last_direct.is_some() {
            return Ok(self.cols.len());
        }
        let Some(sql) = self.prepared_sql.as_deref() else {
            return Err(self.error("HY010", "No prepared or executed statement"));
        };
        if let Some(cols) = self.prepared_columns.as_ref() {
            return Ok(cols.len());
        }
        let source = match parameters::metadata_statement(db, sql) {
            Ok(s) => s,
            Err(diag) => {
                self.diag.push(diag);
                return Err(SQL_ERROR);
            }
        };
        let cols = columns(source.0, false);
        let n = cols.len();
        self.prepared_columns = Some(cols);
        Ok(n)
    }

    pub(super) fn column_meta(&self, number: u16) -> Option<&ColMeta> {
        let cols = self.prepared_columns.as_deref().unwrap_or(&self.cols);
        if number == 0 {
            static BOOKMARK: ColMeta = ColMeta {
                name: String::new(),
                sql_type: SQL_BINARY,
                col_size: rowset::BOOKMARK_BYTES,
                base_column: String::new(),
                base_table: String::new(),
            };
            return (self.bookmarks_enabled() && !cols.is_empty()).then_some(&BOOKMARK);
        }
        cols.get(number as usize - 1)
    }
}

pub(super) fn writable(ptr: usize, bytes: usize) -> bool {
    ptr == 0 || crate::kernel32::memory::inaccessible(ptr, bytes, true).is_none()
}

pub(super) unsafe fn describe_column(
    hstmt: SQLHANDLE,
    column: SQLUSMALLINT,
    name: *mut u8,
    capacity: SQLSMALLINT,
    length: *mut SQLSMALLINT,
    kind: *mut SQLSMALLINT,
    size: *mut SQLULEN,
    digits: *mut SQLSMALLINT,
    nullable: *mut SQLSMALLINT,
    wide: bool,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let (stmt, db, _, _) = match connected_statement(&mut state, hstmt) {
        Ok(parts) => parts,
        Err(rc) => return rc,
    };
    if capacity < 0 {
        return stmt.error("HY090", "Invalid name buffer length");
    }
    match stmt.metadata_count(db) {
        Ok(0) => return stmt.error("07005", "Statement does not return columns"),
        Ok(_) => {}
        Err(rc) => return rc,
    }
    let Some(meta) = stmt.column_meta(column) else {
        return stmt.error("07009", "Invalid column number");
    };
    let unit = if wide { 2 } else { 1 };
    if !writable(name as usize, capacity as usize * unit)
        || !writable(size as usize, size_of::<SQLULEN>())
        || [length, kind, digits, nullable]
            .iter()
            .any(|&p| !writable(p as usize, size_of::<SQLSMALLINT>()))
    {
        return stmt.error("HY009", "Inaccessible column metadata output");
    }
    let (truncated, n) = if wide {
        write_sql_str_w(&meta.name, name.cast(), i32::from(capacity))
    } else {
        write_sql_str_a(&meta.name, name, i32::from(capacity))
    };
    if !size.is_null() {
        size.write_unaligned(meta.col_size);
    }
    let can_null = if column == 0 { 0 } else { SQL_NULLABLE_UNKNOWN };
    for (out, value) in [
        (length, n.min(i16::MAX as usize) as i16),
        (kind, meta.sql_type),
        (digits, 0),
        (nullable, can_null),
    ] {
        if !out.is_null() {
            out.write_unaligned(value);
        }
    }
    if truncated && !name.is_null() {
        stmt.diag
            .push(DiagRecord::new("01004", 0, "Column name truncated"));
        SQL_SUCCESS_WITH_INFO
    } else {
        SQL_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::odbc32::tests::{field, run, with_memory_database};
    use std::ptr::null_mut;

    unsafe fn text_attribute(stmt: SQLHANDLE, column: u16, field: u16) -> String {
        let mut bytes = [0x99u8; 42];
        let mut length = -1i16;
        let p = bytes.as_mut_ptr().add(1);
        assert_eq!(
            SQLColAttributeW(stmt, column, field, p.cast(), 40, &mut length, null_mut()),
            SQL_SUCCESS
        );
        assert_eq!((length % 2, bytes[0], bytes[41]), (0, 0x99, 0x99));
        String::from_utf16(
            &bytes[1..1 + length as usize]
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect::<Vec<_>>(),
        )
        .unwrap()
    }

    #[test]
    fn prepared_results_retain_real_declared_widths_and_column_origins() {
        unsafe {
            with_memory_database(|_, stmt| {
                let mut count = 71i16;
                assert_eq!(SQLNumResultCols(stmt, &mut count), SQL_ERROR);
                assert_eq!(count, 71);
                run(
                    stmt,
                    "CREATE TABLE titles(id INTEGER, label VARCHAR(31), body BLOB)",
                );
                let query = c"SELECT t.label AS \"alias\", t.body, upper(t.label) FROM titles t WHERE t.id=?";
                assert_eq!(
                    SQLPrepare(stmt, query.as_ptr().cast(), SQL_NTS),
                    SQL_SUCCESS
                );
                assert_eq!(SQLNumResultCols(stmt, &mut count), SQL_SUCCESS);
                assert_eq!(count, 3);
                assert_eq!(text_attribute(stmt, 1, 1011), "alias");
                assert_eq!(text_attribute(stmt, 1, 22), "label");
                assert_eq!(text_attribute(stmt, 1, 23), "titles");
                assert_eq!(text_attribute(stmt, 3, 22), "");
                let mut out = [0x55u8; 16];
                let p = out.as_mut_ptr().add(1);
                let mut name = [0x77u8; 10];
                let mut kind = 0;
                assert_eq!(
                    SQLDescribeColW(
                        stmt,
                        1,
                        name.as_mut_ptr().add(1).cast(),
                        4,
                        p.cast(),
                        &mut kind,
                        p.add(2).cast(),
                        p.add(10).cast(),
                        p.add(12).cast()
                    ),
                    SQL_SUCCESS_WITH_INFO
                );
                assert_eq!(
                    (
                        kind,
                        p.cast::<i16>().read_unaligned(),
                        p.add(2).cast::<usize>().read_unaligned()
                    ),
                    (SQL_VARCHAR, 5, 31)
                );
                assert_eq!(name, [0x77, b'a', 0, b'l', 0, b'i', 0, 0, 0, 0x77]);
                assert_eq!((out[0], out[15]), (0x55, 0x55));
                assert_eq!(SQLFetch(stmt), SQL_ERROR);
                assert_eq!(SQLCloseCursor(stmt), SQL_ERROR);
                let mut id = 0i32;
                assert_eq!(
                    SQLBindParam(
                        stmt,
                        1,
                        SQL_C_LONG,
                        SQL_INTEGER_TYPE,
                        10,
                        0,
                        (&mut id as *mut i32).cast(),
                        null_mut()
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(SQLExecute(stmt), SQL_SUCCESS);
                assert_eq!(text_attribute(stmt, 1, 23), "titles");
                assert_eq!(SQLFetch(stmt), SQL_NO_DATA);
            });
        }
    }

    #[test]
    fn describe_is_read_only_and_validates_all_outputs_before_copying() {
        unsafe {
            with_memory_database(|_, stmt| {
                run(stmt, "CREATE TABLE marker(v INTEGER)");
                let mut count = 0i16;
                let sql = c"INSERT INTO marker VALUES (7) RETURNING v";
                assert_eq!(SQLPrepareA(stmt, sql.as_ptr().cast(), SQL_NTS), SQL_SUCCESS);
                assert_eq!(SQLNumResultCols(stmt, &mut count), SQL_SUCCESS);
                assert_eq!(count, 1);
                let mut name = [0x55; 4];
                let mut kind = 41;
                assert_eq!(
                    SQLDescribeColA(
                        stmt,
                        1,
                        name.as_mut_ptr(),
                        4,
                        null_mut(),
                        &mut kind,
                        usize::MAX as *mut usize,
                        null_mut(),
                        null_mut()
                    ),
                    SQL_ERROR
                );
                assert_eq!((name, kind), ([0x55; 4], 41));
                assert_eq!(
                    SQLDescribeColA(
                        stmt,
                        1,
                        name.as_mut_ptr(),
                        4,
                        null_mut(),
                        &mut kind,
                        null_mut(),
                        null_mut(),
                        null_mut()
                    ),
                    SQL_SUCCESS
                );
                assert_eq!((name, kind), ([b'v', 0, 0x55, 0x55], SQL_INTEGER_TYPE));
                let no_result = c"INSERT INTO marker VALUES (8)";
                assert_eq!(
                    SQLPrepareA(stmt, no_result.as_ptr().cast(), SQL_NTS),
                    SQL_SUCCESS
                );
                assert_eq!(SQLNumResultCols(stmt, &mut count), SQL_SUCCESS);
                assert_eq!(count, 0);
                assert_eq!(
                    SQLDescribeColA(
                        stmt,
                        1,
                        null_mut(),
                        0,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut()
                    ),
                    SQL_ERROR
                );
                let mut code = [0u8; 6];
                assert_eq!(
                    SQLGetDiagRecA(
                        SQL_HANDLE_STMT,
                        stmt,
                        1,
                        code.as_mut_ptr(),
                        null_mut(),
                        null_mut(),
                        0,
                        null_mut()
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(&code[..5], b"07005");
                run(stmt, "SELECT count(*) FROM marker");
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(field(stmt, 1), "0");
            });
        }
    }
}
