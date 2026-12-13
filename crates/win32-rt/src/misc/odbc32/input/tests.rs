use super::*;
use crate::misc::odbc32::tests::{check_state, field, run, set, with_memory_database};
use std::ptr::null_mut;

unsafe fn count(stmt: SQLHANDLE) -> SQLLEN {
    let mut bytes = [0x55u8; 10];
    let ptr = bytes.as_mut_ptr().add(1).cast::<SQLLEN>();
    assert_eq!(SQLRowCount(stmt, ptr), SQL_SUCCESS);
    assert_eq!((bytes[0], bytes[9]), (0x55, 0x55));
    ptr.read_unaligned()
}

unsafe fn prepare(stmt: SQLHANDLE, sql: &str) {
    assert_eq!(
        SQLPrepare(stmt, sql.as_ptr(), sql.len() as i32),
        SQL_SUCCESS
    );
}

unsafe fn query(stmt: SQLHANDLE, sql: &str) -> String {
    run(stmt, sql);
    assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
    let text = field(stmt, 1);
    assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
    text
}

#[test]
fn column_array_ordinals_skip_ignored_inputs_and_publish_individual_counts() {
    unsafe {
        type Options = unsafe extern "win64" fn(SQLHANDLE, SQLULEN, *mut SQLULEN) -> SQLRETURN;
        type Bind = unsafe extern "win64" fn(
            SQLHANDLE,
            u16,
            i16,
            i16,
            i16,
            usize,
            i16,
            SQLPOINTER,
            isize,
            *mut isize,
        ) -> SQLRETURN;
        let options: Options =
            std::mem::transmute(crate::lookup_ordinal("odbccu32.dll", 64).unwrap());
        let bind: Bind = std::mem::transmute(crate::lookup_ordinal("odbccu32.dll", 72).unwrap());
        assert_eq!(options as *const (), SQLParamOptions as *const ());
        assert_eq!(bind as *const (), SQLBindParameter as *const ());
        with_memory_database(|conn, stmt| {
            for (kind, expected) in [(153, 1u32), (154, 3)] {
                let mut buf = [0xa5u8; 6];
                let out = buf.as_mut_ptr().add(1).cast::<u32>();
                let mut length = 0;
                assert_eq!(
                    SQLGetInfoW(conn, kind, out.cast(), 4, &mut length),
                    SQL_SUCCESS
                );
                assert_eq!(
                    (out.read_unaligned(), length, buf[0], buf[5]),
                    (expected, 4, 0xa5, 0xa5)
                );
            }
            run(stmt, "CREATE TABLE item(n INTEGER, label TEXT)");
            let mut ids = [0x7fu8; 18];
            let mut names = *b"Jane\0?!\0!!\0!Nina\0!Test\0!";
            let mut indicators = [0x7fu8; 34];
            let mut operations = [0x7fu8; 10];
            let mut statuses = [0x7fu8; 10];
            let mut processed = [0x7fu8; 10];
            let id = ids.as_mut_ptr().add(1).cast::<i32>();
            let len = indicators.as_mut_ptr().add(1).cast::<SQLLEN>();
            let op = operations.as_mut_ptr().add(1).cast::<u16>();
            let result = statuses.as_mut_ptr().add(1).cast::<u16>();
            let n = processed.as_mut_ptr().add(1).cast::<SQLULEN>();
            for (i, (value, bytes)) in [
                (42i32, 4isize),
                (-1, 1000),
                (31, SQL_NTS as isize),
                (85, SQL_NULL_DATA),
            ]
            .into_iter()
            .enumerate()
            {
                id.add(i).write_unaligned(value);
                len.add(i).write_unaligned(bytes);
                op.add(i).write_unaligned(if i == 1 {
                    SQL_PARAM_IGNORE
                } else {
                    SQL_PARAM_PROCEED
                });
            }
            assert_eq!(options(stmt, 4, n), SQL_SUCCESS);
            set(stmt, SQL_ATTR_PARAM_OPERATION_PTR, op as usize);
            set(stmt, SQL_ATTR_PARAM_STATUS_PTR, result as usize);
            assert_eq!(
                bind(
                    stmt,
                    1,
                    1,
                    SQL_C_LONG,
                    SQL_INTEGER_TYPE,
                    10,
                    0,
                    id.cast(),
                    0,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                bind(
                    stmt,
                    2,
                    1,
                    SQL_C_CHAR,
                    SQL_VARCHAR,
                    5,
                    0,
                    names.as_mut_ptr().cast(),
                    6,
                    len
                ),
                SQL_SUCCESS
            );
            run(stmt, "INSERT INTO item VALUES(?,?)");
            assert_eq!(n.read_unaligned(), 4);
            assert_eq!(
                (0..4)
                    .map(|i| result.add(i).read_unaligned())
                    .collect::<Vec<_>>(),
                [0, 7, 0, 0]
            );
            assert_eq!(
                (statuses[0], statuses[9], processed[0], processed[9]),
                (0x7f, 0x7f, 0x7f, 0x7f)
            );
            for i in 0..3 {
                assert_eq!(count(stmt), 1);
                assert_eq!(
                    SQLMoreResults(stmt),
                    if i < 2 { SQL_SUCCESS } else { SQL_NO_DATA }
                );
            }
            assert_eq!(
                query(
                    stmt,
                    "SELECT group_concat(n||':'||ifnull(label,'nil')) FROM item"
                ),
                "42:Jane,31:Nina,85:nil"
            );
            prepare(stmt, "SELECT ?");
            assert_eq!(SQLExecute(stmt), SQL_ERROR);
            check_state(stmt, b"HYC00");
            assert_eq!(n.read_unaligned(), 0);
            assert!((0..4).all(|i| result.add(i).read_unaligned() == SQL_PARAM_UNUSED));
            prepare(stmt, "DELETE FROM item WHERE n=? RETURNING n");
            assert_eq!(SQLExecute(stmt), SQL_ERROR);
            check_state(stmt, b"HYC00");
            assert_eq!(query(stmt, "SELECT count(*) FROM item"), "3");
            run(stmt, "DELETE FROM item WHERE n<?");
            assert_eq!(count(stmt), 1);
            assert_eq!(SQLMoreResults(stmt), SQL_SUCCESS);
            assert_eq!(count(stmt), 0);
            assert_eq!(SQLMoreResults(stmt), SQL_SUCCESS);
            assert_eq!(count(stmt), 1);
            assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
            assert_eq!(SQLMoreResults(stmt), SQL_NO_DATA);
            assert_eq!(query(stmt, "SELECT n FROM item"), "85");
        });
    }
}

#[test]
fn apd_row_bindings_reread_the_offset_and_respect_separate_lengths() {
    unsafe {
        with_memory_database(|conn, stmt| {
            run(stmt, "CREATE TABLE save(n INTEGER, label TEXT)");
            let mut apd = null_mut();
            assert_eq!(SQLAllocHandle(SQL_HANDLE_DESC, conn, &mut apd), SQL_SUCCESS);
            set(stmt, SQL_ATTR_APP_PARAM_DESC, apd as usize);
            let stride = 31;
            let mut records = [0x82u8; 4 * 31 + 1];
            let base = records.as_mut_ptr();
            for i in 0..4 {
                let row = base.add(1 + stride * i);
                row.cast::<i32>().write_unaligned(100 + i as i32);
                row.add(4).cast::<u16>().write_unaligned(0x3b1 + i as u16);
                row.add(6).cast::<u16>().write_unaligned(0x21);
                row.add(8)
                    .cast::<SQLLEN>()
                    .write_unaligned(if i == 1 { -1 } else { 0 });
                row.add(16)
                    .cast::<SQLLEN>()
                    .write_unaligned(if i == 1 { 500 } else { 2 });
            }
            let mut offset = 1usize;
            set(stmt, SQL_ATTR_PARAM_BIND_TYPE, stride);
            set(
                stmt,
                SQL_ATTR_PARAM_BIND_OFFSET_PTR,
                &mut offset as *mut _ as usize,
            );
            set(stmt, SQL_ATTR_PARAMSET_SIZE, 2);
            assert_eq!(
                SQLSetDescRec(
                    apd,
                    1,
                    SQL_C_LONG,
                    0,
                    4,
                    0,
                    0,
                    base.cast(),
                    null_mut(),
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLSetDescRec(
                    apd,
                    2,
                    SQL_C_WCHAR,
                    0,
                    4,
                    0,
                    0,
                    base.add(4).cast(),
                    base.add(16).cast(),
                    base.add(8).cast()
                ),
                SQL_SUCCESS
            );
            for (attr, field, expected) in [
                (SQL_ATTR_PARAM_BIND_TYPE, SQL_DESC_BIND_TYPE, stride),
                (
                    SQL_ATTR_PARAM_BIND_OFFSET_PTR,
                    SQL_DESC_BIND_OFFSET_PTR,
                    &mut offset as *mut _ as usize,
                ),
                (SQL_ATTR_PARAMSET_SIZE, SQL_DESC_ARRAY_SIZE, 2),
            ] {
                let mut v = 0usize;
                let p = (&mut v as *mut usize).cast();
                assert_eq!(
                    SQLGetDescField(apd, 0, field, p, 8, null_mut()),
                    SQL_SUCCESS
                );
                assert_eq!(v, expected);
                v = 0;
                assert_eq!(SQLGetStmtAttrW(stmt, attr, p, 8, null_mut()), SQL_SUCCESS);
                assert_eq!(v, expected);
            }
            prepare(stmt, "INSERT INTO save VALUES(?,?)");
            assert_eq!(SQLExecute(stmt), SQL_SUCCESS);
            assert_eq!(SQLFreeStmt(stmt, SQL_CLOSE), SQL_SUCCESS);
            std::ptr::write(&mut offset, 1 + 2 * stride);
            assert_eq!(SQLExecute(stmt), SQL_SUCCESS);
            assert_eq!(SQLCancel(stmt), SQL_SUCCESS);
            assert_eq!(SQLMoreResults(stmt), SQL_NO_DATA);
            std::ptr::write(&mut offset, usize::MAX);
            assert_eq!(SQLExecute(stmt), SQL_ERROR);
            check_state(stmt, b"HY090");
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, apd), SQL_SUCCESS);
            assert_eq!(
                query(stmt, "SELECT group_concat(n||ifnull(label,'!')) FROM save"),
                "100α,101!,102γ,103δ"
            );
        });
    }
}

#[test]
fn partial_batch_has_row_diagnostics_and_respects_transaction_rollback() {
    unsafe {
        with_memory_database(|conn, stmt| {
            run(stmt, "CREATE TABLE sample(n INTEGER UNIQUE)");
            assert_eq!(
                SQLSetConnectOption(conn, SQL_ATTR_AUTOCOMMIT as u16, 0),
                SQL_SUCCESS
            );
            let mut processed = usize::MAX;
            let mut statuses = [99u16; 3];
            let mut data = [41i32, 41, 62];
            set(
                stmt,
                SQL_ATTR_PARAM_STATUS_PTR,
                statuses.as_mut_ptr() as usize,
            );
            assert_eq!(SQLParamOptions(stmt, 3, &mut processed), SQL_SUCCESS);
            assert_eq!(
                SQLBindParam(
                    stmt,
                    1,
                    SQL_C_LONG,
                    SQL_INTEGER_TYPE,
                    10,
                    0,
                    data.as_mut_ptr().cast(),
                    null_mut()
                ),
                SQL_SUCCESS
            );
            prepare(stmt, "INSERT INTO sample VALUES(?)");
            assert_eq!(SQLExecute(stmt), SQL_SUCCESS_WITH_INFO);
            check_state(stmt, b"23000");
            let mut row = -1isize;
            assert_eq!(
                SQLGetDiagField(
                    SQL_HANDLE_STMT,
                    stmt,
                    1,
                    SQL_DIAG_ROW_NUMBER,
                    (&mut row as *mut isize).cast(),
                    0,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!((row, processed, statuses), (2, 2, [0, 5, 7]));
            assert_eq!(count(stmt), 1);
            assert_eq!(SQLMoreResults(stmt), SQL_NO_DATA);
            assert_eq!(SQLExecute(stmt), SQL_ERROR);
            assert_eq!((processed, statuses), (1, [5, 7, 7]));
            assert_eq!(query(stmt, "SELECT group_concat(n) FROM sample"), "41");
            assert_eq!(SQLEndTran(SQL_HANDLE_DBC, conn, SQL_ROLLBACK), SQL_SUCCESS);
            assert_eq!(
                SQLSetConnectOption(conn, SQL_ATTR_AUTOCOMMIT as u16, 1),
                SQL_SUCCESS
            );
            assert_eq!(query(stmt, "SELECT count(*) FROM sample"), "0");
            let mut ignore = [SQL_PARAM_IGNORE; 3];
            set(
                stmt,
                SQL_ATTR_PARAM_OPERATION_PTR,
                ignore.as_mut_ptr() as usize,
            );
            assert_eq!(SQLExecute(stmt), SQL_SUCCESS);
            assert_eq!((processed, statuses), (3, [7, 7, 7]));
            assert_eq!(count(stmt), 0);
            assert_eq!(query(stmt, "SELECT count(*) FROM sample"), "0");
        });
    }
}

#[test]
fn deferred_sets_resume_once_with_the_original_token_and_current_index() {
    unsafe {
        with_memory_database(|_, stmt| {
            run(stmt, "CREATE TABLE streamed(k INTEGER, body BLOB)");
            let mut processed = 0;
            let mut statuses = [99u16; 3];
            let mut ids = [31i32, 32, 33];
            let mut indicators = [-102isize, -2, SQL_NULL_DATA];
            let token = 0x1234usize as SQLPOINTER;
            assert_eq!(SQLParamOptions(stmt, 3, &mut processed), SQL_SUCCESS);
            set(
                stmt,
                SQL_ATTR_PARAM_STATUS_PTR,
                statuses.as_mut_ptr() as usize,
            );
            assert_eq!(
                SQLBindParam(
                    stmt,
                    1,
                    SQL_C_LONG,
                    SQL_INTEGER_TYPE,
                    10,
                    0,
                    ids.as_mut_ptr().cast(),
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLBindParam(
                    stmt,
                    2,
                    SQL_C_BINARY,
                    SQL_VARBINARY,
                    5,
                    0,
                    token,
                    indicators.as_mut_ptr()
                ),
                SQL_SUCCESS
            );
            prepare(stmt, "INSERT INTO streamed VALUES(?,?)");
            assert_eq!(SQLExecute(stmt), SQL_NEED_DATA);
            assert_eq!((processed, statuses), (1, [7, 7, 7]));
            assert_eq!(SQLParamData(stmt, usize::MAX as *mut SQLPOINTER), SQL_ERROR);
            check_state(stmt, b"HY009");
            assert_eq!(SQLParamOptions(stmt, 1, &mut processed), SQL_ERROR);
            assert_eq!(SQLMoreResults(stmt), SQL_ERROR);
            let mut out = null_mut();
            assert_eq!(SQLParamData(stmt, &mut out), SQL_NEED_DATA);
            assert_eq!(out, token);
            assert_eq!(
                SQLPutData(stmt, [1u8, 2].as_mut_ptr().cast(), 2),
                SQL_SUCCESS
            );
            assert_eq!(SQLParamData(stmt, &mut out), SQL_NEED_DATA);
            assert_eq!((processed, statuses, out), (2, [0, 7, 7], token));
            assert_eq!(
                SQLPutData(stmt, [0xcau8, 0xfe].as_mut_ptr().cast(), 2),
                SQL_SUCCESS
            );
            assert_eq!(SQLParamData(stmt, &mut out), SQL_SUCCESS);
            assert_eq!((processed, statuses), (3, [0, 0, 0]));
            assert_eq!(count(stmt), 1);
            assert_eq!(SQLMoreResults(stmt), SQL_SUCCESS);
            assert_eq!(count(stmt), 1);
            assert_eq!(SQLFreeStmt(stmt, SQL_CLOSE), SQL_SUCCESS);
            assert_eq!(
                query(
                    stmt,
                    "SELECT group_concat(k||':'||ifnull(hex(body),'')) FROM streamed"
                ),
                "31:0102,32:CAFE,33:"
            );
        });
    }
}

#[test]
fn bound_inputs_stop_before_inaccessible_pages_and_keep_separate_nulls() {
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    unsafe {
        let page = 65536;
        let base = VirtualAlloc(
            null_mut(),
            2 * page,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        assert!(!base.is_null());
        let end = base.cast::<u8>().add(page);
        let mut old = 0;
        assert_ne!(VirtualProtect(end.cast(), page, PAGE_NOACCESS, &mut old), 0);
        with_memory_database(|conn, stmt| {
            let mut ind = SQL_NTS as isize;
            let bind = |kind, data, len| SQLBindParam(stmt, 1, kind, kind, 4, 0, data, len);
            let bytes = end.sub(3);
            bytes.write(b'A');
            bytes.add(1).write(b'B');
            bytes.add(2).write(b'C');
            prepare(stmt, "SELECT hex(?)");
            for (kind, ptr, len) in [
                (SQL_C_LONG, bytes, 0),
                (SQL_C_WCHAR, end.sub(1), SQL_NTS as isize),
                (SQL_C_CHAR, bytes, SQL_NTS as isize),
                (SQL_C_CHAR, bytes, 4),
                (SQL_C_BINARY, bytes, 4),
            ] {
                std::ptr::write(&mut ind, len);
                assert_eq!(bind(kind, ptr.cast(), &mut ind), SQL_SUCCESS);
                assert_eq!(SQLExecute(stmt), SQL_ERROR);
                check_state(stmt, b"HY009");
            }
            assert_eq!(
                bind(SQL_C_BINARY, bytes.cast(), end.sub(7).cast()),
                SQL_SUCCESS
            );
            assert_eq!(SQLExecute(stmt), SQL_ERROR);
            check_state(stmt, b"HY009");
            bytes.add(2).write(0);
            assert_eq!(bind(SQL_C_BINARY, bytes.cast(), null_mut()), SQL_SUCCESS);
            assert_eq!(SQLExecute(stmt), SQL_SUCCESS);
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "4142");
            assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
            std::ptr::write(&mut ind, 3);
            assert_eq!(bind(SQL_C_BINARY, bytes.cast(), &mut ind), SQL_SUCCESS);
            assert_eq!(SQLExecute(stmt), SQL_SUCCESS);
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "414200");
            assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
            assert_eq!(bind(SQL_C_WCHAR, bytes.cast(), &mut ind), SQL_SUCCESS);
            assert_eq!(SQLExecute(stmt), SQL_ERROR);
            check_state(stmt, b"HY090");
            let mut apd = null_mut();
            assert_eq!(SQLAllocHandle(SQL_HANDLE_DESC, conn, &mut apd), SQL_SUCCESS);
            set(stmt, SQL_ATTR_APP_PARAM_DESC, apd as usize);
            let mut null = SQL_NULL_DATA;
            assert_eq!(
                SQLSetDescRec(
                    apd,
                    1,
                    SQL_C_CHAR,
                    0,
                    8,
                    0,
                    0,
                    end.cast(),
                    end.cast(),
                    &mut null
                ),
                SQL_SUCCESS
            );
            assert_eq!(query(stmt, "SELECT ? IS NULL"), "1");
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, apd), SQL_SUCCESS);
        });
        assert_ne!(VirtualFree(base, 0, MEM_RELEASE), 0);
    }
}

#[test]
fn batch_header_validation_precedes_dml_and_output_writes() {
    unsafe {
        with_memory_database(|conn, stmt| {
            run(stmt, "CREATE TABLE items(val INTEGER)");
            prepare(stmt, "INSERT INTO items VALUES(?)");
            let mut data = [7i32, 9];
            let mut processed = 0x1234usize;
            let mut statuses = [23u16, 56];
            assert_eq!(SQLParamOptions(stmt, 2, &mut processed), SQL_SUCCESS);
            assert_eq!(SQLParamOptions(stmt, usize::MAX, &mut processed), SQL_ERROR);
            check_state(stmt, b"HY024");
            assert_eq!(
                SQLBindParam(
                    stmt,
                    1,
                    SQL_C_LONG,
                    SQL_INTEGER_TYPE,
                    10,
                    0,
                    data.as_mut_ptr().cast(),
                    null_mut()
                ),
                SQL_SUCCESS
            );
            set(
                stmt,
                SQL_ATTR_PARAM_STATUS_PTR,
                statuses.as_mut_ptr() as usize,
            );
            for attr in [
                SQL_ATTR_PARAM_OPERATION_PTR,
                SQL_ATTR_PARAM_BIND_OFFSET_PTR,
                SQL_ATTR_PARAM_STATUS_PTR,
                SQL_ATTR_PARAMS_PROCESSED_PTR,
            ] {
                set(stmt, attr, usize::MAX - 1);
                assert_eq!(SQLExecute(stmt), SQL_ERROR);
                check_state(stmt, b"HY009");
                assert_eq!((statuses, processed), ([23, 56], 0x1234));
                set(
                    stmt,
                    attr,
                    match attr {
                        SQL_ATTR_PARAM_STATUS_PTR => statuses.as_mut_ptr() as usize,
                        SQL_ATTR_PARAMS_PROCESSED_PTR => &mut processed as *mut _ as usize,
                        _ => 0,
                    },
                );
            }
            let mut operation = [0u16, 3];
            set(
                stmt,
                SQL_ATTR_PARAM_OPERATION_PTR,
                operation.as_mut_ptr() as usize,
            );
            assert_eq!(SQLExecute(stmt), SQL_ERROR);
            check_state(stmt, b"HY024");
            assert_eq!((statuses, processed), ([23, 56], 0x1234));
            assert_eq!(query(stmt, "SELECT count(*) FROM items"), "0");
            assert_eq!(
                SQLBindParameter(
                    stmt,
                    1,
                    4,
                    SQL_C_LONG,
                    SQL_INTEGER_TYPE,
                    10,
                    0,
                    data.as_mut_ptr().cast(),
                    4,
                    null_mut()
                ),
                SQL_ERROR
            );
            check_state(stmt, b"HY105");
            assert_eq!(
                SQLBindParameter(
                    stmt,
                    1,
                    1,
                    SQL_C_CHAR,
                    SQL_VARCHAR,
                    10,
                    0,
                    data.as_mut_ptr().cast(),
                    -1,
                    null_mut()
                ),
                SQL_ERROR
            );
            check_state(stmt, b"HY090");
            assert_eq!(
                SQLBindParam(
                    stmt,
                    1,
                    SQL_C_LONG,
                    SQL_INTEGER_TYPE,
                    10,
                    0,
                    null_mut(),
                    null_mut()
                ),
                SQL_ERROR
            );
            check_state(stmt, b"HY009");
            let bad = usize::MAX as SQLPOINTER;
            let mut n = 97;
            assert_eq!(
                SQLGetStmtAttr(stmt, SQL_ATTR_PARAMSET_SIZE, bad, 8, &mut n),
                SQL_ERROR
            );
            assert_eq!(n, 97);
            let mut len = 42;
            assert_eq!(SQLGetInfo(conn, 153, bad, 4, &mut len), SQL_ERROR);
            assert_eq!(len, 42);
            assert_eq!(SQLRowCount(stmt, bad.cast()), SQL_ERROR);
        });
    }
}
