use super::*;
use crate::misc::odbc32::tests::{field, run, with_memory_database};
use std::ptr::null_mut;

unsafe fn prepare(stmt: SQLHANDLE, sql: &str) {
    assert_eq!(
        SQLPrepareA(stmt, sql.as_ptr(), sql.len() as i32),
        SQL_SUCCESS
    );
}

unsafe fn info(stmt: SQLHANDLE, slot: u16) -> (i16, usize, i16) {
    type Describe =
        unsafe extern "win64" fn(SQLHANDLE, u16, *mut i16, *mut usize, *mut i16, *mut i16) -> i16;
    let entry = crate::lookup_ordinal("odbc32.dll", 58).unwrap();
    let _: Describe = SQLDescribeParam;
    assert_eq!(crate::lookup("odbc32.dll", "SQLDescribeParam"), Some(entry));
    let describe: Describe = std::mem::transmute(entry);
    let mut data = [0xa5u8; 16];
    let ptr = data.as_mut_ptr().add(1);
    let kind = ptr.cast::<i16>();
    let width = ptr.add(2).cast::<usize>();
    let digits = ptr.add(10).cast::<i16>();
    let nullable = ptr.add(12).cast::<i16>();
    assert_eq!(
        describe(stmt, slot, kind, width, digits, nullable),
        SQL_SUCCESS
    );
    assert_eq!(
        (data[0], data[15], digits.read_unaligned()),
        (0xa5, 0xa5, 0)
    );
    (
        kind.read_unaligned(),
        width.read_unaligned(),
        nullable.read_unaligned(),
    )
}

unsafe fn failure(stmt: SQLHANDLE, slot: u16, expected: &[u8; 5]) {
    let mut canary = [0xa5u8; 16];
    let p = canary.as_mut_ptr().add(1);
    assert_eq!(
        SQLDescribeParam(
            stmt,
            slot,
            p.cast(),
            p.add(2).cast(),
            p.add(10).cast(),
            p.add(12).cast()
        ),
        SQL_ERROR
    );
    assert_eq!(canary, [0xa5; 16]);
    let mut state = [0u8; 6];
    assert_eq!(
        SQLGetDiagRecA(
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
}

#[test]
fn insert_markers_use_real_schema_and_never_step_application_sql() {
    unsafe {
        with_memory_database(|conn, stmt| {
            let mut available = 0;
            assert_eq!(SQLGetFunctions(conn, 58, &mut available), SQL_SUCCESS);
            assert_eq!(available, 1);
            let mut info_buf = [0u8; 2];
            assert_eq!(
                SQLGetInfo(conn, 10002, info_buf.as_mut_ptr().cast(), 2, null_mut()),
                SQL_SUCCESS
            );
            assert_eq!(info_buf, *b"Y\0");
            run(
                stmt,
                r#"CREATE TABLE "名?""t" (id INTEGER PRIMARY KEY, generated REAL AS (id+1), label VARCHAR(19) NOT NULL, payload BLOB, ratio REAL)"#,
            );
            let insert = r#"/* ? */ INSERT OR ABORT INTO main."名?""t" ([label], payload, ratio, id)
                VALUES (:name, ?, round(1.2, 1), ?3), (:name, x'01', @r, 77); SELECT ?"#;
            let wide: Vec<_> = insert.encode_utf16().collect();
            assert_eq!(
                SQLPrepareW(stmt, wide.as_ptr(), wide.len() as i32),
                SQL_SUCCESS
            );
            let mut count = 0;
            assert_eq!(SQLNumParams(stmt, &mut count), SQL_SUCCESS);
            assert_eq!(count, 4);
            assert_eq!(info(stmt, 1), (SQL_VARCHAR, 19, 0));
            assert_eq!(info(stmt, 2), (SQL_VARBINARY, 4096, 1));
            assert_eq!(info(stmt, 3), (SQL_INTEGER_TYPE, 10, 0));
            assert_eq!(info(stmt, 4), (SQL_DOUBLE, 15, 1));
            assert_eq!(
                SQLDescribeParam(stmt, 2, null_mut(), null_mut(), null_mut(), null_mut()),
                SQL_SUCCESS
            );
            failure(stmt, 0, b"07009");
            failure(stmt, 5, b"07009");
            // Generated columns are not input positions.
            prepare(
                stmt,
                r#"INSERT INTO "名?""t" VALUES (42, 'a, ''?''', ?, ?)"#,
            );
            assert_eq!(info(stmt, 1), (SQL_VARBINARY, 4096, 1));
            assert_eq!(info(stmt, 2), (SQL_DOUBLE, 15, 1));
            run(stmt, r#"SELECT count(*) FROM "名?""t""#);
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "0");
        });
    }
}

#[test]
fn typed_comparison_markers_use_current_database_and_qualified_names() {
    unsafe {
        with_memory_database(|_, stmt| {
            run(
                stmt,
                "CREATE TABLE records(id INTEGER NOT NULL, body VARCHAR(31))",
            );
            run(stmt, "CREATE TEMP TABLE records(id REAL, body BLOB)");
            prepare(
                stmt,
                "UPDATE main.records AS r SET body = ? WHERE r.id >= ?2 AND ?3 < r.id",
            );
            assert_eq!(info(stmt, 1), (SQL_VARCHAR, 31, 1));
            assert_eq!(info(stmt, 2), (SQL_INTEGER_TYPE, 10, 0));
            assert_eq!(info(stmt, 3), (SQL_INTEGER_TYPE, 10, 0));
            prepare(
                stmt,
                "SELECT '??' FROM records AS r WHERE (r.id = :k OR :k = r.id) AND body = ?",
            );
            assert_eq!(info(stmt, 1), (SQL_DOUBLE, 15, 1));
            assert_eq!(info(stmt, 2), (SQL_VARBINARY, 4096, 1));
            prepare(stmt, "DELETE FROM main.records WHERE id = ?2 -- '?'");
            failure(stmt, 1, b"07009");
            assert_eq!(info(stmt, 2), (SQL_INTEGER_TYPE, 10, 0));
            run(stmt, "DROP TABLE temp.records");
            prepare(stmt, "SELECT id FROM records WHERE body LIKE ?");
            assert_eq!(info(stmt, 1), (SQL_VARCHAR, 31, 1));
        });
    }
}

#[test]
fn marker_errors_do_not_guess_types_or_overwrite_partial_outputs() {
    unsafe {
        assert_eq!(
            SQLDescribeParam(
                null_mut(),
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut()
            ),
            SQL_INVALID_HANDLE
        );
        with_memory_database(|_, stmt| {
            failure(stmt, 1, b"HY010");
            run(stmt, "CREATE TABLE items(x INTEGER, y TEXT)");
            prepare(stmt, "SELECT ? FROM items");
            failure(stmt, 1, b"07009");
            prepare(stmt, "UPDATE items SET x=coalesce(?, 0)");
            failure(stmt, 1, b"HYC00");
            prepare(stmt, "UPDATE items SET x=:v WHERE y=:v");
            failure(stmt, 1, b"HYC00");
            prepare(stmt, "INSERT INTO items VALUES (?+2, ?)");
            failure(stmt, 1, b"HYC00");
            assert_eq!(info(stmt, 2), (SQL_VARCHAR, 255, 1));
            prepare(stmt, "INSERT INTO nowhere VALUES (?)");
            failure(stmt, 1, b"42000");
            prepare(stmt, "INSERT INTO items(y) VALUES (?)");
            let mut ty = -67;
            assert_eq!(
                SQLDescribeParam(
                    stmt,
                    1,
                    &mut ty,
                    usize::MAX as *mut usize,
                    null_mut(),
                    null_mut()
                ),
                SQL_ERROR
            );
            assert_eq!(ty, -67);
            let mut length = -2isize;
            assert_eq!(
                SQLBindParam(
                    stmt,
                    1,
                    SQL_C_CHAR,
                    SQL_VARCHAR,
                    8,
                    0,
                    111 as SQLPOINTER,
                    &mut length
                ),
                SQL_SUCCESS
            );
            assert_eq!(SQLExecute(stmt), SQL_NEED_DATA);
            failure(stmt, 1, b"HY010");
            assert_eq!(SQLCancel(stmt), SQL_SUCCESS);
            assert_eq!(info(stmt, 1), (SQL_VARCHAR, 255, 1));
        });
    }
}

#[test]
fn direct_execution_describes_live_parameters_without_replaying_sql() {
    unsafe {
        with_memory_database(|_, stmt| {
            let mut count = -1;
            run(stmt, "CREATE TABLE direct_values(v INTEGER NOT NULL)");
            assert_eq!(SQLNumParams(stmt, &mut count), SQL_SUCCESS);
            assert_eq!(count, 0);
            failure(stmt, 1, b"07009");
            let mut value = 53i32;
            assert_eq!(
                SQLBindParam(
                    stmt,
                    1,
                    SQL_C_LONG,
                    SQL_INTEGER_TYPE,
                    10,
                    0,
                    (&mut value as *mut i32).cast(),
                    null_mut()
                ),
                SQL_SUCCESS
            );
            run(stmt, "INSERT INTO direct_values(v) VALUES (?)");
            assert_eq!(SQLNumParams(stmt, &mut count), SQL_SUCCESS);
            assert_eq!(count, 1);
            assert_eq!(info(stmt, 1), (SQL_INTEGER_TYPE, 10, 0));
            run(stmt, "SELECT count(*) FROM direct_values WHERE v=?");
            assert_eq!(info(stmt, 1), (SQL_INTEGER_TYPE, 10, 0));
            assert_eq!(
                SQLPrepare(stmt, c"DELETE FROM direct_values".as_ptr().cast(), SQL_NTS),
                SQL_ERROR
            );
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "1");
            assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
            prepare(
                stmt,
                "INSERT INTO direct_values(v) VALUES (:x), (:x) RETURNING :x",
            );
            failure(stmt, 1, b"HYC00");
            let repeated = vec!["(:x)"; 2048].join(",");
            prepare(
                stmt,
                &format!("INSERT INTO direct_values(v) VALUES {repeated}"),
            );
            assert_eq!(info(stmt, 1), (SQL_INTEGER_TYPE, 10, 0));
            run(stmt, "SELECT count(*) FROM direct_values");
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "1");
        });
    }
}

#[test]
fn parameter_metadata_never_compiles_mutating_pragmas() {
    unsafe {
        with_memory_database(|_, stmt| {
            run(stmt, "PRAGMA foreign_keys=OFF");
            prepare(stmt, "; -- marker ?\n /* comment */ PRAGMA foreign_keys=ON");
            failure(stmt, 1, b"HYC00");
            let mut count = 19;
            assert_eq!(SQLNumParams(stmt, &mut count), SQL_ERROR);
            assert_eq!(count, 19);
            run(stmt, "PRAGMA foreign_keys");
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "0");
        });
    }
}

#[test]
fn malformed_and_unaligned_sql_text_is_checked_before_execution() {
    use crate::kernel32::memory::*;
    unsafe {
        let page = 65536;
        let allocation = VirtualAlloc(
            null_mut(),
            2 * page,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        assert!(!allocation.is_null());
        let boundary = allocation.cast::<u8>().add(page);
        let mut old = 0;
        assert_ne!(
            VirtualProtect(boundary.cast(), page, PAGE_NOACCESS, &mut old),
            0
        );
        with_memory_database(|_, stmt| {
            let sql = b"SELECT 71";
            let start = boundary.sub(sql.len());
            std::ptr::copy_nonoverlapping(sql.as_ptr(), start, sql.len());
            assert_eq!(SQLPrepare(stmt, std::ptr::null(), SQL_NTS), SQL_ERROR);
            assert_eq!(SQLPrepare(stmt, start, -7), SQL_ERROR);
            assert_eq!(SQLExecDirect(stmt, start, SQL_NTS), SQL_ERROR);
            assert_eq!(SQLPrepare(stmt, start, sql.len() as i32 + 1), SQL_ERROR);
            assert_eq!(SQLExecDirect(stmt, start, sql.len() as i32), SQL_SUCCESS);
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "71");
            assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
            let wide = "SELECT 52".encode_utf16().chain([0]).collect::<Vec<_>>();
            let ptr = boundary.sub(wide.len() * 2 + 1).cast::<u16>();
            for (i, unit) in wide.iter().enumerate() {
                ptr.add(i).write_unaligned(*unit);
            }
            assert_eq!(SQLPrepareW(stmt, ptr, SQL_NTS), SQL_SUCCESS);
            assert_eq!(SQLExecute(stmt), SQL_SUCCESS);
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "52");
            assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
            ptr.add(wide.len() - 1).write_unaligned(0x2020);
            assert_eq!(SQLExecDirectW(stmt, ptr, SQL_NTS), SQL_ERROR);
            assert_eq!(SQLNumParams(stmt, boundary.sub(1).cast()), SQL_ERROR);
        });
        assert_ne!(VirtualFree(allocation, 0, MEM_RELEASE), 0);
    }
}
