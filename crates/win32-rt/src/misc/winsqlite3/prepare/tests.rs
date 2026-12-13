use super::*;

unsafe fn open() -> *mut c_void {
    let mut db = null_mut();
    assert_eq!(sqlite3_open(c":memory:".as_ptr(), &mut db), SQLITE_OK);
    db
}

#[test]
fn all_six_prepare_entries_stop_at_nul_and_publish_original_tail_offsets() {
    type Narrow = unsafe extern "win64" fn(
        *mut c_void,
        *const c_char,
        c_int,
        *mut *mut c_void,
        *mut *const c_char,
    ) -> c_int;
    type Wide = unsafe extern "win64" fn(
        *mut c_void,
        *const c_void,
        c_int,
        *mut *mut c_void,
        *mut *const c_void,
    ) -> c_int;
    type Narrow3 = unsafe extern "win64" fn(
        *mut c_void,
        *const c_char,
        c_int,
        u32,
        *mut *mut c_void,
        *mut *const c_char,
    ) -> c_int;
    type Wide3 = unsafe extern "win64" fn(
        *mut c_void,
        *const c_void,
        c_int,
        u32,
        *mut *mut c_void,
        *mut *const c_void,
    ) -> c_int;
    unsafe {
        let db = open();
        let first = "SELECT length('Ω');";
        let sql = format!("{first} SELECT 7\0");
        for wide in [true, false] {
            let mut source = vec![0x91u8];
            let parsed = if wide {
                source.extend(sql.encode_utf16().flat_map(u16::to_le_bytes));
                2 * first.encode_utf16().count()
            } else {
                source.extend_from_slice(sql.as_bytes());
                first.len()
            };
            let text = source.as_ptr().add(1);
            for version in ["", "_v2", "_v3"] {
                let name = format!("sqlite3_prepare{}{version}", if wide { "16" } else { "" });
                let addr = crate::lookup("winsqlite3.dll", &name).unwrap();
                for bytes in [0, parsed as c_int, -1, c_int::MAX] {
                    let mut out = [0x5au8; 19];
                    let stmt = out.as_mut_ptr().add(1).cast::<*mut c_void>();
                    let tail = out.as_mut_ptr().add(10).cast::<*const u8>();
                    let rc = match (wide, version == "_v3") {
                        (false, false) => std::mem::transmute::<*const (), Narrow>(addr)(
                            db,
                            text.cast(),
                            bytes,
                            stmt,
                            tail.cast(),
                        ),
                        (true, false) => std::mem::transmute::<*const (), Wide>(addr)(
                            db,
                            text.cast(),
                            bytes,
                            stmt,
                            tail.cast(),
                        ),
                        (false, true) => std::mem::transmute::<*const (), Narrow3>(addr)(
                            db,
                            text.cast(),
                            bytes,
                            1,
                            stmt,
                            tail.cast(),
                        ),
                        (true, true) => std::mem::transmute::<*const (), Wide3>(addr)(
                            db,
                            text.cast(),
                            bytes,
                            1,
                            stmt,
                            tail.cast(),
                        ),
                    };
                    assert_eq!(rc, SQLITE_OK, "{name} bytes={bytes}");
                    assert_eq!([out[0], out[9], out[18]], [0x5a; 3]);
                    let compiled = stmt.read_unaligned();
                    assert_eq!(
                        tail.read_unaligned(),
                        text.add(if bytes == 0 { 0 } else { parsed })
                    );
                    assert_eq!(compiled.is_null(), bytes == 0);
                    if bytes != 0 {
                        assert_eq!(sqlite3_step(compiled), SQLITE_ROW);
                        assert_eq!(sqlite3_column_int(compiled, 0), 1);
                        assert_eq!(sqlite3_finalize(compiled), SQLITE_OK);
                    }
                }
            }
        }
        assert_eq!(sqlite3_close(db), SQLITE_OK);
    }
}

#[test]
fn output_aliases_and_unreadable_inputs_do_not_leak_statements() {
    unsafe {
        let db = open();
        let mut data = [0x7au8; 18];
        let stmt = data.as_mut_ptr().add(1).cast::<*mut c_void>();
        let overlap = data.as_mut_ptr().add(7).cast();
        let sql = c"SELECT 3".as_ptr();
        assert_eq!(
            sqlite3_prepare_v2(db, sql, -1, stmt, overlap),
            SQLITE_MISUSE
        );
        assert_eq!(
            sqlite3_prepare_v3(db, sql, -1, 1, stmt, usize::MAX as *mut _),
            SQLITE_MISUSE
        );
        assert_eq!(
            sqlite3_prepare(db, sql, -1, usize::MAX as *mut _, null_mut()),
            SQLITE_MISUSE
        );
        assert_eq!(data, [0x7a; 18]);
        for bad in [null(), usize::MAX as *const c_char] {
            assert_eq!(
                sqlite3_prepare_v2(db, bad, 8, stmt, null_mut()),
                SQLITE_MISUSE
            );
            assert!(stmt.read_unaligned().is_null());
        }
        assert!(sqlite3_next_stmt(db, null_mut()).is_null());
        assert_eq!(sqlite3_close(db), SQLITE_OK);
        for bad in [db, null_mut(), data.as_mut_ptr().cast()] {
            assert_eq!(
                sqlite3_prepare_v2(bad, sql, -1, stmt, null_mut()),
                SQLITE_MISUSE
            );
            assert!(stmt.read_unaligned().is_null());
        }
    }
}

#[test]
fn sql_limit_distinguishes_a_terminated_batch_from_a_counted_unterminated_input() {
    unsafe {
        let db = open();
        let batch = CString::new("SELECT 5;".repeat(512)).unwrap();
        let old = sqlite3_limit(db, 1, 2048);
        assert!(old > 2048);
        let mut stmt = null_mut();
        let mut tail = null();
        assert_eq!(
            sqlite3_prepare_v2(db, batch.as_ptr(), -1, &mut stmt, &mut tail),
            SQLITE_OK
        );
        assert_eq!(tail, batch.as_ptr().add(9));
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_int(stmt, 0), 5);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(
            sqlite3_prepare_v2(
                db,
                batch.as_ptr(),
                batch.as_bytes().len() as i32,
                &mut stmt,
                &mut tail
            ),
            SQLITE_TOOBIG
        );
        assert!(stmt.is_null());
        assert_eq!(sqlite3_limit(db, 1, old), 2048);
        assert_eq!(sqlite3_close(db), SQLITE_OK);
    }
}

#[test]
fn reentrant_close_during_authorization_cannot_invalidate_prepare() {
    struct State {
        db: *mut c_void,
        observed: i32,
    }
    unsafe extern "win64" fn callback(
        state: *mut State,
        _: c_int,
        _: *const c_char,
        _: *const c_char,
        _: *const c_char,
        _: *const c_char,
    ) -> c_int {
        (*state).observed = sqlite3_close_v2((*state).db);
        SQLITE_OK
    }
    unsafe {
        let db = open();
        let mut state = State { db, observed: -1 };
        let entry = callback as *const () as usize;
        crate::register_native_va(entry as u64, entry);
        assert_eq!(
            sqlite3_set_authorizer(db, entry, std::ptr::addr_of_mut!(state).cast()),
            SQLITE_OK
        );
        let mut stmt = null_mut();
        assert_eq!(
            sqlite3_prepare_v2(db, c"SELECT 17".as_ptr(), -1, &mut stmt, null_mut()),
            SQLITE_OK
        );
        assert_eq!(state.observed, SQLITE_BUSY);
        assert_eq!(sqlite3_set_authorizer(db, 0, null_mut()), SQLITE_OK);
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_int(stmt, 0), 17);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(sqlite3_close(db), SQLITE_OK);
    }
}
