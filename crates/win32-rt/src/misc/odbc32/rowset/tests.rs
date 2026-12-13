use super::*;
use crate::misc::odbc32::tests::{check_state, field, run, set, with_memory_database};
use std::ptr::null_mut;

#[test]
fn registered_bulk_bookmarks_round_trip_unaligned_column_arrays_and_partial_errors() {
    unsafe {
        type Bulk = unsafe extern "win64" fn(SQLHANDLE, SQLSMALLINT) -> SQLRETURN;
        let _: Bulk = SQLBulkOperations;
        let entry = crate::lookup_ordinal("odbccu32.dll", 78).unwrap();
        let manager: Bulk =
            std::mem::transmute(crate::lookup_ordinal("odbc32.dll", 78).unwrap());
        assert_eq!(manager(null_mut(), 7), SQL_INVALID_HANDLE);
        let fetch: Bulk = std::mem::transmute(entry);
        assert_eq!(fetch(null_mut(), 7), SQL_INVALID_HANDLE);
        with_memory_database(|conn, stmt| {
            let mut feature = 0u16;
            assert_eq!(SQLGetFunctions(conn, 24, &mut feature), SQL_SUCCESS);
            assert_eq!(feature, 1);
            let mut info = 0u32;
            assert_eq!(
                SQLGetInfo(conn, 167, (&mut info as *mut u32).cast(), 4, null_mut()),
                SQL_SUCCESS
            );
            assert_eq!(info & 0xf0000, 0x80000);
            assert_eq!(fetch(conn, 7), SQL_INVALID_HANDLE);
            assert_eq!(fetch(stmt, 7), SQL_ERROR);
            check_state(stmt, b"HY010");
            set(stmt, SQL_ATTR_USE_BOOKMARKS, SQL_UB_VARIABLE);
            set(stmt, SQL_ATTR_ROW_ARRAY_SIZE, 3);
            let mut keys_buf = [0xa5u8; 26];
            let mut values_buf = [0xa5u8; 14];
            let mut lengths_buf = [0xa5u8; 26];
            let mut statuses_buf = [0xa5u8; 8];
            let mut count_buf = [0xa5u8; 10];
            let keys = keys_buf.as_mut_ptr().add(1).cast::<u64>();
            let values = values_buf.as_mut_ptr().add(1).cast::<i32>();
            let lengths = lengths_buf.as_mut_ptr().add(1).cast::<SQLLEN>();
            let statuses = statuses_buf.as_mut_ptr().add(1).cast::<u16>();
            let count = count_buf.as_mut_ptr().add(1).cast::<usize>();
            set(stmt, SQL_ATTR_ROWS_FETCHED_PTR, count as usize);
            set(stmt, SQL_ATTR_ROW_STATUS_PTR, statuses as usize);
            assert_eq!(
                SQLBindCol(stmt, 0, SQL_C_BINARY, keys.cast(), 8, null_mut()),
                SQL_SUCCESS
            );
            // Fixed-size C data ignores BufferLength, including for column strides.
            assert_eq!(
                SQLBindCol(stmt, 1, SQL_C_LONG, values.cast(), 0, lengths),
                SQL_SUCCESS
            );
            run(stmt, "VALUES (123), (NULL), (-456), (99)");
            let (mut ty, mut width, mut nullable) = (0i16, 0usize, 1i16);
            assert_eq!(
                SQLDescribeColW(
                    stmt,
                    0,
                    null_mut(),
                    0,
                    null_mut(),
                    &mut ty,
                    &mut width,
                    null_mut(),
                    &mut nullable
                ),
                SQL_SUCCESS
            );
            assert_eq!((ty, width, nullable), (SQL_BINARY, 8, 0));
            let mut bytes = 0;
            assert_eq!(
                SQLColAttribute(
                    stmt,
                    0,
                    SQL_DESC_OCTET_LENGTH as u16,
                    null_mut(),
                    0,
                    null_mut(),
                    &mut bytes
                ),
                SQL_SUCCESS
            );
            assert_eq!(bytes, 8);
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(count.read_unaligned(), 3);
            let key1 = keys.read_unaligned();
            let key2 = keys.add(1).read_unaligned();
            let key3 = keys.add(2).read_unaligned();
            assert_ne!(key1, key3);
            assert_eq!(
                (values.read_unaligned(), values.add(2).read_unaligned()),
                (123, -456)
            );
            assert_eq!(lengths.add(1).read_unaligned(), SQL_NULL_DATA);
            assert_eq!(SQLSetPos(stmt, 2, 0, 0), SQL_SUCCESS);
            let mut key_bytes = [0u8; 8];
            let mut length = 0;
            assert_eq!(
                SQLGetData(
                    stmt,
                    0,
                    SQL_C_BINARY,
                    key_bytes.as_mut_ptr().cast(),
                    3,
                    &mut length
                ),
                SQL_SUCCESS_WITH_INFO
            );
            assert_eq!(length, 8);
            assert_eq!(
                SQLGetData(
                    stmt,
                    0,
                    SQL_C_BINARY,
                    key_bytes.as_mut_ptr().add(3).cast(),
                    5,
                    &mut length
                ),
                SQL_SUCCESS
            );
            assert_eq!(length, 5);
            assert_eq!(u64::from_le_bytes(key_bytes), key2);
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!(statuses.add(1).read_unaligned(), SQL_ROW_NOROW);
            assert_eq!(values.read_unaligned(), 99);
            keys.write_unaligned(key3);
            keys.add(1).write_unaligned(0);
            keys.add(2).write_unaligned(key1);
            values.add(1).write_unaligned(313);
            assert_eq!(fetch(stmt, 7), SQL_SUCCESS_WITH_INFO);
            check_state(stmt, b"HY111");
            let (mut row, mut column, mut rc) = (0isize, -1i32, 0i16);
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
            assert_eq!(
                SQLGetDiagFieldW(
                    SQL_HANDLE_STMT,
                    stmt,
                    1,
                    SQL_DIAG_COLUMN_NUMBER,
                    (&mut column as *mut i32).cast(),
                    0,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLGetDiagField(
                    SQL_HANDLE_STMT,
                    stmt,
                    0,
                    SQL_DIAG_RETURNCODE,
                    (&mut rc as *mut i16).cast(),
                    0,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!((row, column, rc), (2, 0, SQL_SUCCESS_WITH_INFO));
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(
                (
                    statuses.read_unaligned(),
                    statuses.add(1).read_unaligned(),
                    statuses.add(2).read_unaligned()
                ),
                (0, SQL_ROW_ERROR, 0)
            );
            assert_eq!(
                (
                    values.read_unaligned(),
                    values.add(1).read_unaligned(),
                    values.add(2).read_unaligned()
                ),
                (-456, 313, 123)
            );
            assert_eq!(
                (lengths.read_unaligned(), lengths.add(2).read_unaligned()),
                (4, 4)
            );
            assert_eq!(SQLFetch(stmt), SQL_ERROR);
            check_state(stmt, b"HY010");
            keys.add(1).write_unaligned(key2);
            assert_eq!(fetch(stmt, 7), SQL_SUCCESS);
            assert_eq!(count.read_unaligned(), 3);
            assert_eq!(lengths.add(1).read_unaligned(), SQL_NULL_DATA);
            set(stmt, SQL_ATTR_FETCH_BOOKMARK_PTR, keys as usize);
            assert_eq!(
                SQLFetchScroll(stmt, SQL_FETCH_BOOKMARK as i16, -1),
                SQL_SUCCESS
            );
            assert_eq!(field(stmt, 1), "<null>");
            assert_eq!(SQLSetPos(stmt, 3, 0, 0), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "99");
            assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
            run(stmt, "VALUES (100), (200), (300)");
            assert_eq!(fetch(stmt, 7), SQL_ERROR);
            check_state(stmt, b"HY111");
            assert_eq!(count.read_unaligned(), 0);
            for buf in [
                &keys_buf[..],
                &values_buf[..],
                &lengths_buf[..],
                &statuses_buf[..],
                &count_buf[..],
            ] {
                assert_eq!((buf[0], buf[buf.len() - 1]), (0xa5, 0xa5));
            }
        });
    }
}

#[test]
fn descriptor_row_stride_offset_and_bookmark_binding_are_shared_and_checked() {
    unsafe {
        with_memory_database(|conn, stmt| {
            let mut desc = null_mut();
            assert_eq!(
                SQLAllocHandle(SQL_HANDLE_DESC, conn, &mut desc),
                SQL_SUCCESS
            );
            set(stmt, SQL_ATTR_USE_BOOKMARKS, SQL_UB_VARIABLE);
            set(stmt, SQL_ATTR_APP_ROW_DESC, desc as usize);
            set(stmt, SQL_ATTR_ROW_ARRAY_SIZE, 2);
            let mut count = 0usize;
            assert_eq!(
                SQLGetDescField(
                    desc,
                    0,
                    SQL_DESC_ARRAY_SIZE,
                    (&mut count as *mut usize).cast(),
                    0,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!(count, 2);
            let mut bytes = [0x55u8; 48];
            let p = bytes.as_mut_ptr();
            let mut offset = 1usize;
            set(
                stmt,
                SQL_ATTR_ROW_BIND_OFFSET_PTR,
                (&mut offset as *mut usize) as usize,
            );
            assert_eq!(
                SQLSetDescField(desc, 0, SQL_DESC_BIND_TYPE, 23 as SQLPOINTER, 0),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLBindCol(stmt, 0, SQL_C_BINARY, p.cast(), 8, null_mut()),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLBindCol(stmt, 1, SQL_C_LONG, p.add(8).cast(), 4, p.add(12).cast()),
                SQL_SUCCESS
            );
            let mut n = -1i16;
            assert_eq!(
                SQLGetDescField(
                    desc,
                    0,
                    SQL_DESC_COUNT,
                    (&mut n as *mut i16).cast(),
                    0,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!(n, 1);
            let mut target: *mut u8 = null_mut();
            assert_eq!(
                SQLGetDescField(
                    desc,
                    0,
                    SQL_DESC_DATA_PTR,
                    (&mut target as *mut *mut u8).cast(),
                    0,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!(target, p);
            run(stmt, "VALUES (101), (202), (303)");
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            let key1 = p.add(1).cast::<u64>().read_unaligned();
            let key2 = p.add(24).cast::<u64>().read_unaligned();
            assert_eq!(p.add(9).cast::<i32>().read_unaligned(), 101);
            assert_eq!(p.add(32).cast::<i32>().read_unaligned(), 202);
            assert_eq!(p.add(36).cast::<SQLLEN>().read_unaligned(), 4);
            offset = 2;
            p.add(offset).cast::<u64>().write_unaligned(key2);
            p.add(offset + 23).cast::<u64>().write_unaligned(key1);
            assert_eq!(SQLBulkOperations(stmt, 7), SQL_SUCCESS);
            assert_eq!(p.add(10).cast::<i32>().read_unaligned(), 202);
            assert_eq!(p.add(33).cast::<i32>().read_unaligned(), 101);
            assert_eq!(p.add(37).cast::<SQLLEN>().read_unaligned(), 4);
            assert_eq!((bytes[0], bytes[23], bytes[47]), (0x55, 0x55, 0x55));
            set(stmt, SQL_ATTR_ROW_BIND_TYPE, usize::MAX);
            let original = bytes;
            assert_eq!(SQLBulkOperations(stmt, 7), SQL_ERROR);
            check_state(stmt, b"HY090");
            assert_eq!(original, bytes);
            assert_eq!(SQLFreeStmt(stmt, SQL_UNBIND), SQL_SUCCESS);
            set(stmt, SQL_ATTR_ROW_BIND_TYPE, 23);
            // SQL_UNBIND leaves the bookmark record outside SQL_DESC_COUNT.
            assert_eq!(SQLBulkOperations(stmt, 7), SQL_SUCCESS);
            assert_eq!(
                SQLBindCol(stmt, 0, SQL_C_BINARY, null_mut(), 0, null_mut()),
                SQL_SUCCESS
            );
            assert_eq!(SQLBulkOperations(stmt, 7), SQL_ERROR);
            check_state(stmt, b"HY092");
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, desc), SQL_SUCCESS);
        });
    }
}

#[test]
fn static_scroll_uses_block_start_previous_size_and_overlap_diagnostics() {
    unsafe {
        with_memory_database(|_, stmt| {
            set(stmt, SQL_ATTR_ROW_ARRAY_SIZE, 3);
            run(stmt, "VALUES (1), (2), (3), (4), (5)");
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(SQLSetPos(stmt, 2, 0, 0), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "2");
            set(stmt, SQL_ATTR_ROW_ARRAY_SIZE, 2);
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "4");
            assert_eq!(SQLFetchScroll(stmt, SQL_FETCH_LAST as i16, 0), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "4");
            assert_eq!(
                SQLFetchScroll(stmt, SQL_FETCH_RELATIVE as i16, -2),
                SQL_SUCCESS
            );
            assert_eq!(field(stmt, 1), "2");
            assert_eq!(
                SQLFetchScroll(stmt, SQL_FETCH_PRIOR as i16, 0),
                SQL_SUCCESS_WITH_INFO
            );
            check_state(stmt, b"01S06");
            assert_eq!(field(stmt, 1), "1");
            assert_eq!(
                SQLFetchScroll(stmt, SQL_FETCH_ABSOLUTE as i16, isize::MIN),
                SQL_NO_DATA
            );
            assert_eq!(
                SQLFetchScroll(stmt, SQL_FETCH_RELATIVE as i16, isize::MAX),
                SQL_NO_DATA
            );
            assert_eq!(SQLFetchScroll(stmt, SQL_FETCH_PRIOR as i16, 0), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "4");
            assert_eq!(SQLSetPos(stmt, 3, 0, 0), SQL_ERROR);
            check_state(stmt, b"HY107");
        });
    }
}

#[test]
fn disabled_bookmarks_rejected_and_no_write_operations_advertised() {
    unsafe {
        with_memory_database(|_, stmt| {
            let mut keys = [0x55u8; 8];
            assert_eq!(
                SQLSetStmtAttr(stmt, SQL_ATTR_ROW_ARRAY_SIZE, null_mut(), 0),
                SQL_ERROR
            );
            assert_eq!(
                SQLSetStmtAttr(stmt, SQL_ATTR_ROW_ARRAY_SIZE, usize::MAX as SQLPOINTER, 0),
                SQL_SUCCESS_WITH_INFO
            );
            check_state(stmt, b"01S02");
            let mut rows = 0usize;
            assert_eq!(
                SQLGetStmtAttr(
                    stmt,
                    SQL_ATTR_ROW_ARRAY_SIZE,
                    (&mut rows as *mut usize).cast(),
                    0,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!(rows, MAX_ROWSET);
            set(stmt, SQL_ATTR_ROW_ARRAY_SIZE, 1);
            assert_eq!(
                SQLBindCol(
                    stmt,
                    0,
                    SQL_C_BINARY,
                    keys.as_mut_ptr().cast(),
                    8,
                    null_mut()
                ),
                SQL_ERROR
            );
            run(stmt, "VALUES (11)");
            for operation in [4, 5, 6, 7, 42] {
                assert_eq!(SQLBulkOperations(stmt, operation), SQL_ERROR);
                check_state(stmt, b"HY092");
            }
            assert_eq!(
                SQLSetStmtAttr(
                    stmt,
                    SQL_ATTR_USE_BOOKMARKS,
                    SQL_UB_VARIABLE as SQLPOINTER,
                    0
                ),
                SQL_ERROR
            );
            check_state(stmt, b"24000");
            assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
            set(stmt, SQL_ATTR_USE_BOOKMARKS, SQL_UB_VARIABLE);
            assert_eq!(
                SQLBindCol(
                    stmt,
                    0,
                    SQL_C_BINARY,
                    keys.as_mut_ptr().cast(),
                    7,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            run(stmt, "VALUES (11)");
            assert_eq!(SQLFetch(stmt), SQL_ERROR);
            check_state(stmt, b"22001");
            assert_eq!(keys, [0x55; 8]);
            assert_eq!(
                SQLBindCol(
                    stmt,
                    0,
                    SQL_C_BINARY,
                    keys.as_mut_ptr().cast(),
                    8,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLExtendedFetch(stmt, SQL_FETCH_NEXT, 0, null_mut(), null_mut()),
                SQL_SUCCESS
            );
            assert_eq!(SQLBulkOperations(stmt, 7), SQL_ERROR);
            check_state(stmt, b"HY010");
            assert_eq!(SQLFetchScroll(stmt, SQL_FETCH_FIRST as i16, 0), SQL_SUCCESS);
            assert_eq!(SQLBulkOperations(stmt, 7), SQL_SUCCESS);
        });
    }
}

#[test]
fn failed_rows_and_lossy_conversions_preserve_target_width_and_report_diagnostics() {
    unsafe {
        with_memory_database(|_, stmt| {
            let mut scalars = [0xa5u8; 14];
            let mut lengths = [-11isize; 3];
            let mut status = [99u16; 3];
            let ptr = scalars.as_mut_ptr().add(1);
            set(stmt, SQL_ATTR_ROW_ARRAY_SIZE, 3);
            set(stmt, SQL_ATTR_ROW_STATUS_PTR, status.as_mut_ptr() as usize);
            assert_eq!(
                SQLBindCol(stmt, 1, SQL_C_FLOAT, ptr.cast(), 0, lengths.as_mut_ptr()),
                SQL_SUCCESS
            );
            run(stmt, "VALUES ('bad-number'), (2.5), (1e100)");
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS_WITH_INFO);
            assert_eq!(status, [SQL_ROW_ERROR, SQL_ROW_SUCCESS, SQL_ROW_ERROR]);
            assert_eq!(lengths, [-11, 4, -11]);
            assert_eq!(&scalars[..5], &[0xa5; 5]);
            assert_eq!(&scalars[5..9], &2.5f32.to_le_bytes());
            assert_eq!(&scalars[9..], &[0xa5; 5]);
            check_state(stmt, b"22018");
            assert_eq!(
                SQLGetData(stmt, 1, SQL_C_DOUBLE, ptr.cast(), 8, null_mut()),
                SQL_ERROR
            );
            check_state(stmt, b"HY109");
            assert_eq!(SQLSetPos(stmt, 2, 0, 0), SQL_SUCCESS);
            assert_eq!(
                SQLGetData(stmt, 1, SQL_C_LONG, ptr.cast(), 0, null_mut()),
                SQL_SUCCESS_WITH_INFO
            );
            check_state(stmt, b"01S07");
            assert_eq!(ptr.cast::<i32>().read_unaligned(), 2);
            assert_eq!(
                SQLGetData(stmt, 1, SQL_C_LONG, ptr.cast(), 0, null_mut()),
                SQL_NO_DATA
            );
            assert_eq!(SQLFreeStmt(stmt, SQL_UNBIND), SQL_SUCCESS);
            run(
                stmt,
                "SELECT 'not numeric', '18446744073709551615', '18446744073709551616'",
            );
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(
                SQLGetData(stmt, 1, SQL_C_DOUBLE, ptr.cast(), 8, null_mut()),
                SQL_ERROR
            );
            check_state(stmt, b"22018");
            assert_eq!(
                SQLGetData(stmt, 2, SQL_C_UBIGINT, ptr.cast(), 8, null_mut()),
                SQL_SUCCESS
            );
            assert_eq!(ptr.cast::<u64>().read_unaligned(), u64::MAX);
            assert_eq!(
                SQLGetData(stmt, 3, SQL_C_UBIGINT, ptr.cast(), 8, null_mut()),
                SQL_ERROR
            );
            check_state(stmt, b"22003");
            assert_eq!(ptr.cast::<u64>().read_unaligned(), u64::MAX);
        });
    }
}

#[test]
fn row_preflight_guards_every_slot_before_writes_and_retrieve_off_preserves_bookmarks() {
    use crate::kernel32::memory::*;
    unsafe {
        let page = 65536;
        let mem = VirtualAlloc(
            null_mut(),
            2 * page,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        assert!(!mem.is_null());
        let boundary = mem.cast::<u8>().add(page);
        let mut old = 0;
        assert_ne!(
            VirtualProtect(boundary.cast(), page, PAGE_NOACCESS, &mut old),
            0
        );
        with_memory_database(|_, stmt| {
            let mut keys = [0u64; 2];
            set(stmt, SQL_ATTR_ROW_ARRAY_SIZE, 2);
            set(stmt, SQL_ATTR_USE_BOOKMARKS, SQL_UB_VARIABLE);
            assert_eq!(
                SQLBindCol(
                    stmt,
                    0,
                    SQL_C_BINARY,
                    keys.as_mut_ptr().cast(),
                    8,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            let data = boundary.sub(5);
            data.write_bytes(0xa5, 5);
            assert_eq!(
                SQLBindCol(stmt, 1, SQL_C_LONG, data.cast(), 0, null_mut()),
                SQL_SUCCESS
            );
            run(stmt, "VALUES (11), (22)");
            assert_eq!(SQLFetch(stmt), SQL_ERROR);
            check_state(stmt, b"HY009");
            assert_eq!(keys, [0, 0]);
            assert_eq!(data.cast::<i32>().read_unaligned(), 0xa5a5a5a5u32 as i32);
            assert_eq!(
                SQLSetStmtOption(stmt, SQL_ATTR_RETRIEVE_DATA as u16, 0),
                SQL_SUCCESS
            );
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert!(keys[0] != 0 && keys[0] != keys[1]);
            assert_eq!(data.cast::<i32>().read_unaligned(), 0xa5a5a5a5u32 as i32);
            let mut length = -1isize;
            assert_eq!(
                SQLGetData(stmt, 0, SQL_C_BINARY, data.cast(), 8, &mut length),
                SQL_ERROR
            );
            check_state(stmt, b"HY009");
            assert_eq!(length, -1);
            assert_eq!(
                SQLGetData(stmt, 1, SQL_C_LONG, boundary.sub(3).cast(), 0, &mut length),
                SQL_ERROR
            );
            check_state(stmt, b"HY009");
            assert_eq!(length, -1);
            assert_eq!(
                SQLGetData(stmt, 1, SQL_C_LONG, data.cast(), 0, &mut length),
                SQL_SUCCESS
            );
            assert_eq!((length, data.cast::<i32>().read_unaligned()), (4, 11));
            assert_eq!(SQLFreeStmt(stmt, SQL_UNBIND), SQL_SUCCESS);
            assert_eq!(
                SQLBindCol(stmt, 0, SQL_C_BINARY, null_mut(), 0, null_mut()),
                SQL_SUCCESS
            );
            set(stmt, SQL_ATTR_RETRIEVE_DATA, 1);
            set(stmt, SQL_ATTR_ROW_BIND_TYPE, usize::MAX);
            assert_eq!(
                SQLBindCol(stmt, 1, SQL_C_CHAR, data.cast(), 0, null_mut()),
                SQL_SUCCESS
            );
            assert_eq!(SQLFetchScroll(stmt, SQL_FETCH_FIRST as i16, 0), SQL_ERROR);
            check_state(stmt, b"HY090");
        });
        assert_ne!(VirtualFree(mem, 0, MEM_RELEASE), 0);
    }
}

#[test]
fn forward_only_restrictions_apply_to_partial_blocks() {
    unsafe {
        with_memory_database(|_, stmt| {
            set(stmt, SQL_ATTR_CURSOR_TYPE, 0);
            set(stmt, SQL_ATTR_ROW_ARRAY_SIZE, 2);
            run(stmt, "VALUES (7)");
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            let mut data = 0i32;
            assert_eq!(
                SQLGetData(
                    stmt,
                    1,
                    SQL_C_LONG,
                    (&mut data as *mut i32).cast(),
                    4,
                    null_mut()
                ),
                SQL_ERROR
            );
            check_state(stmt, b"HY109");
            assert_eq!(SQLSetPos(stmt, 1, 0, 0), SQL_ERROR);
            check_state(stmt, b"HY109");
            assert_eq!(SQLFetchScroll(stmt, SQL_FETCH_PRIOR as i16, 0), SQL_ERROR);
            check_state(stmt, b"HY106");
        });
    }
}

#[test]
fn disconnect_requires_transaction_completion_then_invalidates_cursor_and_descriptors() {
    unsafe {
        let (mut env, mut conn, mut stmt, mut desc) =
            (null_mut(), null_mut(), null_mut(), null_mut());
        assert_eq!(SQLAllocEnv(&mut env), SQL_SUCCESS);
        assert_eq!(SQLAllocConnect(env, &mut conn), SQL_SUCCESS);
        let connect = || {
            SQLDriverConnectA(
                conn,
                null_mut(),
                c"Driver=SQLite3;Database=:memory:;".as_ptr().cast(),
                SQL_NTS as i16,
                null_mut(),
                0,
                null_mut(),
                0,
            )
        };
        assert_eq!(connect(), SQL_SUCCESS);
        assert_eq!(SQLAllocStmt(conn, &mut stmt), SQL_SUCCESS);
        assert_eq!(
            SQLAllocHandle(SQL_HANDLE_DESC, conn, &mut desc),
            SQL_SUCCESS
        );
        set(stmt, SQL_ATTR_USE_BOOKMARKS, SQL_UB_VARIABLE);
        run(stmt, "BEGIN");
        run(stmt, "VALUES (7)");
        assert_eq!(SQLDisconnect(conn), SQL_ERROR);
        let mut state = [0u8; 6];
        assert_eq!(
            SQLGetDiagRec(
                SQL_HANDLE_DBC,
                conn,
                1,
                state.as_mut_ptr(),
                null_mut(),
                null_mut(),
                0,
                null_mut()
            ),
            SQL_SUCCESS
        );
        assert_eq!(&state[..5], b"25000");
        assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
        assert_eq!(SQLEndTran(SQL_HANDLE_DBC, conn, SQL_ROLLBACK), SQL_SUCCESS);
        assert_eq!(SQLDisconnect(conn), SQL_SUCCESS);
        assert_eq!(connect(), SQL_SUCCESS);
        assert_eq!(
            SQLBulkOperations(stmt, SQL_FETCH_BY_BOOKMARK),
            SQL_INVALID_HANDLE
        );
        assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, desc), SQL_INVALID_HANDLE);
        assert_eq!(SQLDisconnect(conn), SQL_SUCCESS);
        assert_eq!(SQLFreeConnect(conn), SQL_SUCCESS);
        assert_eq!(SQLFreeEnv(env), SQL_SUCCESS);
    }
}

#[test]
fn static_refresh_rebinds_one_row_or_the_block_and_preserves_position() {
    unsafe {
        with_memory_database(|conn, stmt| {
            let mut flags = 0u32;
            let info = (&mut flags as *mut u32).cast();
            for (kind, expected) in [(79, 3), (146, 1), (167, 0x0008_124f)] {
                assert_eq!(SQLGetInfo(conn, kind, info, 4, null_mut()), SQL_SUCCESS);
                assert_eq!(flags, expected);
            }
            assert_eq!(SQLCloseCursor(stmt), SQL_ERROR);
            check_state(stmt, b"24000");
            assert_eq!(SQLFreeStmt(stmt, SQL_CLOSE), SQL_SUCCESS);
            set(stmt, SQL_ATTR_USE_BOOKMARKS, SQL_UB_VARIABLE);
            set(stmt, SQL_ATTR_ROW_ARRAY_SIZE, 2);
            set(stmt, SQL_ATTR_RETRIEVE_DATA, 0);
            let mut keys = [0u64; 2];
            let mut data = [-1i32; 2];
            let mut status = [0u16; 2];
            let mut count = 0usize;
            set(stmt, SQL_ATTR_ROW_STATUS_PTR, status.as_mut_ptr() as usize);
            set(
                stmt,
                SQL_ATTR_ROWS_FETCHED_PTR,
                std::ptr::addr_of_mut!(count) as usize,
            );
            assert_eq!(
                SQLBindCol(
                    stmt,
                    0,
                    SQL_C_BINARY,
                    keys.as_mut_ptr().cast(),
                    8,
                    null_mut()
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLBindCol(stmt, 1, SQL_C_LONG, data.as_mut_ptr().cast(), 0, null_mut()),
                SQL_SUCCESS
            );
            run(stmt, "VALUES (31),(42),(53)");
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!((count, data), (2, [-1, -1]));
            let original = keys;
            keys.fill(0);
            status.fill(0xaa);
            assert_eq!(SQLSetPos(stmt, 2, 1, 0), SQL_SUCCESS);
            assert_eq!(
                (keys, data, status),
                ([0, original[1]], [-1, 42], [0xaa, SQL_ROW_SUCCESS])
            );
            assert_eq!(field(stmt, 1), "42");
            assert_eq!(SQLSetPos(stmt, 0, 1, 0), SQL_SUCCESS);
            assert_eq!(
                (keys, data, status, count),
                (original, [31, 42], [SQL_ROW_SUCCESS; 2], 2)
            );
            assert_eq!(field(stmt, 1), "42");
            assert_eq!(SQLSetPos(stmt, 0, 0, 0), SQL_ERROR);
            check_state(stmt, b"HY109");
            set(stmt, SQL_ATTR_ROW_ARRAY_SIZE, 1);
            assert_eq!(SQLSetPos(stmt, 0, 1, 0), SQL_ERROR);
            check_state(stmt, b"HY107");
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(SQLSetPos(stmt, 0, 1, 0), SQL_SUCCESS);
            assert_eq!((count, data), (1, [53, 42]));
        });
    }
}

#[test]
fn length_only_bindings_work_with_implicit_and_explicit_descriptors() {
    unsafe {
        with_memory_database(|conn, stmt| {
            for explicit in [false, true] {
                let mut desc = null_mut();
                if explicit {
                    assert_eq!(
                        SQLAllocHandle(SQL_HANDLE_DESC, conn, &mut desc),
                        SQL_SUCCESS
                    );
                    set(stmt, SQL_ATTR_APP_ROW_DESC, desc as usize);
                }
                let mut bytes = [0x55u8; 26];
                let lengths = bytes.as_mut_ptr().add(1).cast::<SQLLEN>();
                set(stmt, SQL_ATTR_ROW_ARRAY_SIZE, 3);
                run(stmt, "VALUES ('data'),(NULL),('é')");
                assert_eq!(
                    SQLBindCol(stmt, 1, SQL_C_WCHAR, null_mut(), 0, lengths),
                    SQL_SUCCESS
                );
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(lengths.read_unaligned(), 8);
                assert_eq!(lengths.add(1).read_unaligned(), SQL_NULL_DATA);
                assert_eq!(lengths.add(2).read_unaligned(), 2);
                assert_eq!((bytes[0], bytes[25]), (0x55, 0x55));
                assert_eq!(
                    SQLBindCol(stmt, 1, SQL_C_CHAR, null_mut(), 0, null_mut()),
                    SQL_SUCCESS
                );
                if explicit {
                    let mut size = -1i16;
                    assert_eq!(
                        SQLGetDescField(
                            desc,
                            0,
                            SQL_DESC_COUNT,
                            std::ptr::addr_of_mut!(size).cast(),
                            0,
                            null_mut()
                        ),
                        SQL_SUCCESS
                    );
                    assert_eq!(size, 0);
                    assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, desc), SQL_SUCCESS);
                }
                assert_eq!(SQLCloseCursor(stmt), SQL_SUCCESS);
            }
        });
    }
}
