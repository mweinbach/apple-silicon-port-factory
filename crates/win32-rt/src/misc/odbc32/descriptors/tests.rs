use super::*;
use crate::misc::odbc32::tests::{check_state, field, run, set, with_memory_database};
use std::ptr::null_mut;

unsafe fn attr(stmt: SQLHANDLE, attribute: i32) -> usize {
    let mut bytes = [0xa5u8; 10];
    let output = bytes.as_mut_ptr().add(1).cast::<usize>();
    let mut n = -1i32;
    assert_eq!(
        SQLGetStmtAttrW(stmt, attribute, output.cast(), 0, &mut n),
        SQL_SUCCESS
    );
    assert_eq!((bytes[0], bytes[9], n), (0xa5, 0xa5, 8));
    output.read_unaligned()
}
unsafe fn handle(stmt: SQLHANDLE, role: i32) -> SQLHANDLE {
    let h = attr(stmt, role) as SQLHANDLE;
    assert!(!h.is_null());
    h
}
unsafe fn number(desc: SQLHANDLE, record: i16, key: i16, size: usize) -> usize {
    let mut bytes = [0xa5u8; 10];
    let output = bytes.as_mut_ptr().add(1);
    let mut n = -1i32;
    assert_eq!(
        SQLGetDescField(desc, record, key, output.cast(), 0, &mut n),
        SQL_SUCCESS,
        "field {key}"
    );
    assert_eq!((bytes[0], bytes[size + 1], n), (0xa5, 0xa5, size as i32));
    let mut value = [0u8; 8];
    value[..size].copy_from_slice(&bytes[1..1 + size]);
    usize::from_ne_bytes(value)
}
unsafe fn status(kind: i16, h: SQLHANDLE, code: &[u8; 5]) {
    let mut bytes = [0u8; 6];
    assert_eq!(
        SQLGetDiagRec(
            kind,
            h,
            1,
            bytes.as_mut_ptr(),
            null_mut(),
            null_mut(),
            0,
            null_mut()
        ),
        SQL_SUCCESS
    );
    assert_eq!(&bytes[..5], code);
}
unsafe fn put(desc: SQLHANDLE, record: i16, field: i16, value: usize) -> SQLRETURN {
    SQLSetDescFieldW(desc, record, field, value as SQLPOINTER, 0)
}
unsafe fn prepare(stmt: SQLHANDLE, sql: &str) {
    assert_eq!(
        SQLPrepare(stmt, sql.as_ptr(), sql.len() as i32),
        SQL_SUCCESS
    );
}

#[test]
fn allocation_follows_the_environment_and_connection_lifetime() {
    unsafe {
        let mut env = null_mut();
        let mut dbc = null_mut();
        assert_eq!(
            SQLAllocHandle(SQL_HANDLE_ENV, null_mut(), &mut env),
            SQL_SUCCESS
        );
        assert_eq!(SQLAllocHandle(SQL_HANDLE_DBC, env, &mut dbc), SQL_ERROR);
        status(SQL_HANDLE_ENV, env, b"HY010");
        assert!(dbc.is_null());
        assert_eq!(
            SQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, SQL_OV_ODBC3 as SQLPOINTER, 0),
            SQL_SUCCESS
        );
        assert_eq!(SQLAllocHandle(SQL_HANDLE_DBC, env, &mut dbc), SQL_SUCCESS);
        for kind in [SQL_HANDLE_STMT, SQL_HANDLE_DESC] {
            let mut child = env;
            assert_eq!(SQLAllocHandle(kind, dbc, &mut child), SQL_ERROR);
            status(SQL_HANDLE_DBC, dbc, b"08003");
            assert!(child.is_null());
        }
        assert_eq!(SQLFreeConnect(dbc), SQL_SUCCESS);
        assert_eq!(SQLFreeEnv(env), SQL_SUCCESS);
    }
}

#[test]
fn owned_descriptors_cannot_be_replaced_freed_or_reused_across_statements() {
    unsafe {
        with_memory_database(|conn, stmt| {
            let mut second = null_mut();
            assert_eq!(SQLAllocStmt(conn, &mut second), SQL_SUCCESS);
            let ids = ROLES.map(|role| handle(second, role));
            for (i, h) in ids.into_iter().enumerate() {
                assert!(!ids[..i].contains(&h));
                assert_ne!(h, handle(stmt, ROLES[i]));
                assert_eq!(number(h, -1, SQL_DESC_ALLOC_TYPE, 2), 1);
                assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, h), SQL_ERROR);
                status(SQL_HANDLE_DESC, h, b"HY017");
                assert_eq!(SQLSetStmtAttr(stmt, SQL_ATTR_APP_ROW_DESC, h, 0), SQL_ERROR);
                check_state(stmt, b"HY017");
            }
            for role in [SQL_ATTR_IMP_ROW_DESC, SQL_ATTR_IMP_PARAM_DESC] {
                assert_eq!(SQLSetStmtAttr(second, role, null_mut(), 0), SQL_ERROR);
                check_state(second, b"HY017");
            }
            set(second, SQL_ATTR_APP_ROW_DESC, ids[0] as usize);
            assert_eq!(SQLFreeConnect(conn), SQL_ERROR);
            status(SQL_HANDLE_DBC, conn, b"HY010");
            assert_eq!(SQLFreeStmt(second, SQL_DROP), SQL_SUCCESS);
            for h in ids {
                assert_eq!(
                    SQLGetDescField(h, 0, SQL_DESC_ALLOC_TYPE, null_mut(), 0, null_mut()),
                    SQL_INVALID_HANDLE
                );
            }
            assert_eq!(
                SQLSetStmtAttr(stmt, SQL_ATTR_APP_ROW_DESC, ids[0], 0),
                SQL_ERROR
            );
            check_state(stmt, b"HY024");
            assert_eq!(
                SQLSetStmtAttr(stmt, SQL_ATTR_ENABLE_AUTO_IPD, 1 as SQLPOINTER, 0),
                SQL_ERROR
            );
            check_state(stmt, b"HYC00");
            assert_eq!(SQLSetStmtAttr(stmt, 34567, null_mut(), 0), SQL_ERROR);
            check_state(stmt, b"HY092");
            assert_eq!(attr(stmt, SQL_ATTR_CURSOR_TYPE), 3);
        })
    }
}

#[test]
fn shared_application_headers_detach_without_destroying_implicit_bindings() {
    unsafe {
        with_memory_database(|conn, stmt| {
            let (mut other, mut shared) = (null_mut(), null_mut());
            assert_eq!(SQLAllocStmt(conn, &mut other), SQL_SUCCESS);
            assert_eq!(
                SQLAllocHandle(SQL_HANDLE_DESC, conn, &mut shared),
                SQL_SUCCESS
            );
            let ard = handle(stmt, SQL_ATTR_APP_ROW_DESC);
            let mut result = [0i32; 2];
            set(stmt, SQL_ATTR_ROW_ARRAY_SIZE, 2);
            assert_eq!(
                SQLBindCol(
                    stmt,
                    1,
                    SQL_C_LONG,
                    result.as_mut_ptr().cast(),
                    4,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                number(ard, 1, SQL_DESC_DATA_PTR, 8),
                result.as_ptr() as usize
            );
            set(stmt, SQL_ATTR_APP_ROW_DESC, shared as usize);
            set(other, SQL_ATTR_APP_ROW_DESC, shared as usize);
            assert_eq!(attr(stmt, SQL_ATTR_ROW_ARRAY_SIZE), 1);
            set(other, SQL_ATTR_ROW_ARRAY_SIZE, 5);
            assert_eq!(number(shared, 0, SQL_DESC_ARRAY_SIZE, 8), 5);
            assert_eq!(attr(stmt, SQL_ATTR_ROW_ARRAY_SIZE), 5);
            assert_eq!(put(shared, 0, SQL_DESC_BIND_TYPE, 17), SQL_SUCCESS);
            assert_eq!(number(shared, 0, SQL_DESC_BIND_TYPE, 4), 17);
            assert_eq!(attr(other, SQL_ATTR_ROW_BIND_TYPE), 17);
            assert_eq!(SQLCopyDesc(ard, shared), SQL_SUCCESS);
            assert_eq!(number(shared, 0, SQL_DESC_ALLOC_TYPE, 2), 2);
            assert_eq!(attr(other, SQL_ATTR_ROW_ARRAY_SIZE), 2);
            assert_eq!(SQLFreeStmt(other, SQL_UNBIND), SQL_SUCCESS);
            assert_eq!(number(shared, 0, SQL_DESC_COUNT, 2), 0);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, shared), SQL_SUCCESS);
            assert_eq!(handle(stmt, SQL_ATTR_APP_ROW_DESC), ard);
            assert_eq!(attr(other, SQL_ATTR_ROW_ARRAY_SIZE), 1);
            run(stmt, "SELECT 11 UNION ALL SELECT 31");
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(result, [11, 31]);
            assert_eq!(SQLFreeStmt(other, SQL_DROP), SQL_SUCCESS);
        })
    }
}

#[test]
fn ird_reads_prepared_and_executed_columns_preserving_statement_diagnostics() {
    unsafe {
        with_memory_database(|conn, stmt| {
            let ird = handle(stmt, SQL_ATTR_IMP_ROW_DESC);
            let mut copy = null_mut();
            assert_eq!(
                SQLAllocHandle(SQL_HANDLE_DESC, conn, &mut copy),
                SQL_SUCCESS
            );
            assert_eq!(SQLCopyDesc(ird, copy), SQL_ERROR);
            status(SQL_HANDLE_DESC, copy, b"HY007");
            assert_eq!(put(ird, 0, SQL_DESC_COUNT, 1), SQL_ERROR);
            status(SQL_HANDLE_DESC, ird, b"HY016");
            assert_eq!(
                SQLGetDescField(ird, 0, SQL_DESC_TYPE, null_mut(), 0, null_mut()),
                SQL_ERROR
            );
            status(SQL_HANDLE_DESC, ird, b"07009");
            set(stmt, SQL_ATTR_USE_BOOKMARKS, SQL_UB_VARIABLE);
            run(stmt, "CREATE TABLE example(n INTEGER, v VARCHAR(37))");
            prepare(stmt, "SELECT n AS serial, v FROM example");
            assert_eq!(
                SQLSetStmtAttr(stmt, SQL_ATTR_USE_BOOKMARKS, null_mut(), 0),
                SQL_ERROR
            );
            assert_eq!(number(ird, 0, SQL_DESC_COUNT, 2), 2);
            assert_eq!(number(ird, 0, SQL_DESC_TYPE, 2), SQL_BINARY as u16 as usize);
            assert_eq!(number(ird, 1, SQL_DESC_NUM_PREC_RADIX, 4), 10);
            assert_eq!(number(ird, 2, SQL_DESC_LENGTH, 8), 37);
            check_state(stmt, b"HY011");
            let mut name = [0xa5u8; 10];
            let mut len = [0xa5u8; 10];
            let wide = name.as_mut_ptr().add(1).cast::<u16>();
            let bytes = len.as_mut_ptr().add(1).cast::<isize>();
            let (mut chars, mut ty, mut precision) = (0, 0, 0);
            assert_eq!(
                SQLGetDescRecW(
                    ird,
                    1,
                    wide,
                    4,
                    &mut chars,
                    &mut ty,
                    null_mut(),
                    bytes,
                    &mut precision,
                    null_mut(),
                    null_mut()
                ),
                SQL_SUCCESS_WITH_INFO
            );
            status(SQL_HANDLE_DESC, ird, b"01004");
            assert_eq!(
                (chars, ty, bytes.read_unaligned(), precision),
                (6, SQL_INTEGER_TYPE, 4, 10)
            );
            assert_eq!(&name[1..9], b"s\0e\0r\0\0\0");
            assert_eq!((name[0], name[9], len[0], len[9]), (0xa5, 0xa5, 0xa5, 0xa5));
            let mut n = -1;
            assert_eq!(
                SQLGetDescFieldW(ird, 1, 22, wide.cast(), 8, &mut n),
                SQL_SUCCESS
            );
            assert_eq!((wide.read_unaligned(), n), (b'n' as u16, 2));
            assert_eq!(SQLCopyDesc(ird, copy), SQL_SUCCESS);
            assert_eq!(SQLCopyDesc(copy, ird), SQL_ERROR);
            status(SQL_HANDLE_DESC, ird, b"HY016");
            assert_eq!(SQLExecute(stmt), SQL_SUCCESS);
            assert_eq!(number(ird, 0, SQL_DESC_COUNT, 2), 2);
            assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
            run(stmt, "SELECT v FROM example");
            assert_eq!(number(ird, 0, SQL_DESC_COUNT, 2), 1);
            assert_eq!(number(ird, 1, SQL_DESC_TYPE, 2), SQL_VARCHAR as usize);
            assert_eq!(number(copy, 0, SQL_DESC_COUNT, 2), 2);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, copy), SQL_SUCCESS);
        })
    }
}

#[test]
fn descriptor_fields_drive_row_array_fetches_and_binding_changes() {
    unsafe {
        with_memory_database(|_, stmt| {
            let ard = handle(stmt, SQL_ATTR_APP_ROW_DESC);
            let ird = handle(stmt, SQL_ATTR_IMP_ROW_DESC);
            let mut values = [0i32; 2];
            let mut count = 0usize;
            let mut states = [99u16; 2];
            assert_eq!(put(ard, 0, SQL_DESC_ARRAY_SIZE, 2), SQL_SUCCESS);
            assert_eq!(
                put(ard, 1, SQL_DESC_CONCISE_TYPE, SQL_C_LONG as usize),
                SQL_SUCCESS
            );
            assert_eq!(
                put(ard, 1, SQL_DESC_DATA_PTR, values.as_mut_ptr() as usize),
                SQL_SUCCESS
            );
            assert_eq!(
                put(
                    ird,
                    0,
                    SQL_DESC_ARRAY_STATUS_PTR,
                    states.as_mut_ptr() as usize
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                put(
                    ird,
                    0,
                    SQL_DESC_ROWS_PROCESSED_PTR,
                    &mut count as *mut _ as usize
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                attr(stmt, rowset::SQL_ATTR_ROW_STATUS_PTR),
                states.as_ptr() as usize
            );
            run(stmt, "SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 5");
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!((values, count, states), ([2, 3], 2, [0, 0]));
            assert_eq!(
                put(ard, 1, SQL_DESC_TYPE, SQL_C_SHORT as usize),
                SQL_SUCCESS
            );
            assert_eq!(number(ard, 1, SQL_DESC_DATA_PTR, 8), 0);
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!((values, count, states), ([2, 3], 1, [0, 3]));
            assert_eq!(field(stmt, 1), "5");
        })
    }
}

#[test]
fn ipd_and_apd_describe_actual_bindings_and_reset_together() {
    unsafe {
        with_memory_database(|_, stmt| {
            let apd = handle(stmt, SQL_ATTR_APP_PARAM_DESC);
            let ipd = handle(stmt, SQL_ATTR_IMP_PARAM_DESC);
            let mut n = 0usize;
            let mut param = 93i32;
            let mut octets = 4isize;
            set(
                stmt,
                SQL_ATTR_PARAMS_PROCESSED_PTR,
                &mut n as *mut _ as usize,
            );
            assert_eq!(
                number(ipd, 0, SQL_DESC_ROWS_PROCESSED_PTR, 8),
                &n as *const _ as usize
            );
            prepare(stmt, "SELECT ? + 7");
            assert_eq!(
                SQLBindParameter(
                    stmt,
                    1,
                    1,
                    SQL_C_LONG,
                    SQL_INTEGER_TYPE,
                    10,
                    0,
                    (&mut param as *mut i32).cast(),
                    4,
                    &mut octets
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                number(apd, 1, SQL_DESC_DATA_PTR, 8),
                &param as *const _ as usize
            );
            assert_eq!(
                number(apd, 1, SQL_DESC_INDICATOR_PTR, 8),
                &octets as *const _ as usize
            );
            assert_eq!(number(ipd, 1, SQL_DESC_PARAMETER_TYPE, 2), 1);
            assert_eq!(number(ipd, 1, SQL_DESC_PRECISION, 2), 10);
            assert_eq!(number(ipd, 1, SQL_DESC_TYPE, 2), SQL_INTEGER_TYPE as usize);
            assert_eq!(put(ipd, 0, SQL_DESC_ARRAY_SIZE, 4), SQL_ERROR);
            status(SQL_HANDLE_DESC, ipd, b"HY091");
            assert_eq!(SQLExecute(stmt), SQL_SUCCESS);
            assert_eq!(n, 1);
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "100");
            assert_eq!(SQLFreeStmt(stmt, SQL_RESET_PARAMS), SQL_SUCCESS);
            for d in [ipd, apd] {
                assert_eq!(number(d, 0, SQL_DESC_COUNT, 2), 0);
            }
        })
    }
}

#[test]
fn data_at_execution_locks_shared_descriptors_until_cancel() {
    unsafe {
        with_memory_database(|conn, stmt| {
            let (mut other, mut apd) = (null_mut(), null_mut());
            assert_eq!(SQLAllocStmt(conn, &mut other), SQL_SUCCESS);
            assert_eq!(SQLAllocHandle(SQL_HANDLE_DESC, conn, &mut apd), SQL_SUCCESS);
            for s in [stmt, other] {
                set(s, SQL_ATTR_APP_PARAM_DESC, apd as usize);
            }
            let mut n = -2isize;
            prepare(stmt, "SELECT ?");
            assert_eq!(
                SQLBindParameter(
                    stmt,
                    1,
                    1,
                    SQL_C_CHAR,
                    SQL_VARCHAR,
                    16,
                    0,
                    123 as SQLPOINTER,
                    16,
                    &mut n
                ),
                SQL_SUCCESS
            );
            assert_eq!(SQLExecute(stmt), SQL_NEED_DATA);
            assert_eq!(SQLFreeStmt(stmt, SQL_DROP), SQL_ERROR);
            check_state(stmt, b"HY010");
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, apd), SQL_ERROR);
            status(SQL_HANDLE_DESC, apd, b"HY010");
            assert_eq!(SQLFreeStmt(other, SQL_RESET_PARAMS), SQL_ERROR);
            check_state(other, b"HY010");
            assert_eq!(put(apd, 0, SQL_DESC_COUNT, 0), SQL_ERROR);
            status(SQL_HANDLE_DESC, apd, b"HY010");
            assert_eq!(SQLCancel(stmt), SQL_SUCCESS);
            assert_eq!(number(apd, 0, SQL_DESC_COUNT, 2), 1);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, apd), SQL_SUCCESS);
            assert_eq!(SQLFreeStmt(other, SQL_DROP), SQL_SUCCESS);
        })
    }
}

#[test]
fn invalid_record_outputs_and_input_names_are_atomic() {
    unsafe {
        with_memory_database(|conn, stmt| {
            let mut d = null_mut();
            let bad = (usize::MAX - 1) as SQLPOINTER;
            assert_eq!(SQLAllocHandle(SQL_HANDLE_DESC, conn, &mut d), SQL_SUCCESS);
            assert_eq!(SQLSetDescFieldW(d, 2, SQL_DESC_NAME, bad, 8), SQL_ERROR);
            status(SQL_HANDLE_DESC, d, b"HY009");
            assert_eq!(number(d, 0, SQL_DESC_COUNT, 2), 0);
            let ird = handle(stmt, SQL_ATTR_IMP_ROW_DESC);
            run(stmt, "SELECT 1 AS value");
            let mut bytes = [0xa5u8; 16];
            let mut len = -1i16;
            assert_eq!(
                SQLGetDescRec(
                    ird,
                    1,
                    bytes.as_mut_ptr(),
                    16,
                    &mut len,
                    null_mut(),
                    null_mut(),
                    bad.cast(),
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                SQL_ERROR
            );
            status(SQL_HANDLE_DESC, ird, b"HY009");
            assert_eq!((bytes, len), ([0xa5; 16], -1));
            assert_eq!(
                SQLGetDescField(
                    ird,
                    1,
                    SQL_DESC_NAME,
                    bytes.as_mut_ptr().cast(),
                    16,
                    bad.cast()
                ),
                SQL_ERROR
            );
            status(SQL_HANDLE_DESC, ird, b"HY009");
            assert_eq!(bytes, [0xa5; 16]);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, d), SQL_SUCCESS);
        })
    }
}
