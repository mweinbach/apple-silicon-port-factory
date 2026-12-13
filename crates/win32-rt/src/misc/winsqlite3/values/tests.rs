// Compare actual SQLite column bytes, including embedded NULs. All databases
// in this module are private :memory: connections.
use super::*;
use std::ptr::null_mut;
use std::sync::atomic::AtomicUsize;

unsafe fn open() -> *mut c_void {
    let mut db = null_mut();
    assert_eq!(sqlite3_open(c":memory:".as_ptr(), &mut db), SQLITE_OK);
    db
}
unsafe fn prepare(db: *mut c_void, sql: &CStr) -> *mut c_void {
    let mut stmt = null_mut();
    assert_eq!(
        sqlite3_prepare_v2(db, sql.as_ptr(), -1, &mut stmt, null_mut()),
        SQLITE_OK
    );
    stmt
}
unsafe fn text(stmt: *mut c_void, n: c_int) -> Vec<u8> {
    let ptr = sqlite3_column_text(stmt, n);
    assert!(!ptr.is_null());
    std::slice::from_raw_parts(ptr, sqlite3_column_bytes(stmt, n) as usize).to_vec()
}
fn callback(address: *const ()) -> usize {
    crate::register_native_va(address as u64, address as usize);
    address as usize
}

#[test]
fn checked_binding_distinguishes_unsigned_lengths_odd_bytes_and_terminated_text() {
    type Bind =
        unsafe extern "win64" fn(*mut c_void, c_int, *const c_char, u64, usize, u8) -> c_int;
    let _: Bind = sqlite3_bind_text64;
    let entry = crate::lookup("winsqlite3.dll", "sqlite3_bind_text64").unwrap();
    let bind: Bind = unsafe { std::mem::transmute(entry) };
    unsafe {
        let db = open();
        let stmt = prepare(db, c"SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8");
        let utf16 = [0xffu8, 0x41, 0, 0, 0, 0x42, 0, 0xff];
        let be = [0xffu8, 0, 0x41, 0x03, 0xa9, 0xff];
        let empty = [0u8];
        assert_eq!(
            sqlite3_bind_text16(stmt, 1, utf16.as_ptr().add(1).cast(), 7, SQLITE_TRANSIENT),
            SQLITE_OK
        );
        assert_eq!(
            sqlite3_bind_text16(stmt, 2, utf16.as_ptr().add(1).cast(), -1, SQLITE_TRANSIENT),
            SQLITE_OK
        );
        assert_eq!(
            bind(
                stmt,
                3,
                be.as_ptr().add(1).cast(),
                5,
                SQLITE_TRANSIENT,
                SQLITE_UTF16BE as u8
            ),
            SQLITE_OK
        );
        assert_eq!(
            bind(stmt, 4, c"ABC".as_ptr(), 3, SQLITE_TRANSIENT, UTF8_ZT as u8),
            SQLITE_OK
        );
        assert_eq!(
            bind(stmt, 5, c"ABC".as_ptr(), 2, SQLITE_TRANSIENT, UTF8_ZT as u8),
            SQLITE_MISUSE
        );
        assert_eq!(
            bind(stmt, 5, c"ABC".as_ptr(), 3, SQLITE_TRANSIENT, 0),
            SQLITE_MISUSE
        );
        assert_eq!(
            sqlite3_bind_blob64(stmt, 6, empty.as_ptr().cast(), 0, SQLITE_STATIC),
            SQLITE_OK
        );
        assert_eq!(
            bind(
                stmt,
                7,
                null(),
                u64::MAX,
                SQLITE_TRANSIENT,
                SQLITE_UTF16 as u8
            ),
            SQLITE_OK
        );
        assert_eq!(
            sqlite3_bind_blob(stmt, 8, empty.as_ptr().cast(), -1, SQLITE_TRANSIENT),
            SQLITE_MISUSE
        );
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(text(stmt, 0), b"A\0B");
        assert_eq!(text(stmt, 1), b"A");
        assert_eq!(text(stmt, 2), "AΩ".as_bytes());
        assert_eq!(text(stmt, 3), b"ABC");
        assert_eq!(sqlite3_column_type(stmt, 4), SQLITE_NULL);
        assert_eq!(sqlite3_column_type(stmt, 5), SQLITE_BLOB);
        assert_eq!(sqlite3_column_bytes(stmt, 5), 0);
        assert_eq!(sqlite3_column_type(stmt, 6), SQLITE_NULL);
        assert_eq!(sqlite3_column_type(stmt, 7), SQLITE_NULL);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(sqlite3_close(db), SQLITE_OK);
    }
}

#[test]
fn oversized_bind_clears_old_value_sets_diagnostics_and_releases_guest_storage_once() {
    static RELEASES: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn dispose(ptr: *const u8) {
        if !ptr.is_null() {
            RELEASES.fetch_add(1, Ordering::SeqCst);
        }
    }
    let supports_error_reporting = sql_sym!(
        "sqlite3_set_errmsg",
        unsafe extern "C" fn(*mut c_void, c_int, *const c_char) -> c_int
    )
    .is_some();
    let dtor = callback(dispose as *const ());
    unsafe {
        let db = open();
        let stmt = prepare(db, c"SELECT ?1");
        let ptr = c"testing".as_ptr();
        RELEASES.store(0, Ordering::SeqCst);
        assert_eq!(sqlite3_bind_text(stmt, 1, ptr, -1, dtor), SQLITE_OK);
        assert_eq!(
            sqlite3_bind_text64(stmt, 1, ptr, u64::MAX, dtor, SQLITE_UTF16 as u8),
            SQLITE_TOOBIG
        );
        if supports_error_reporting {
            assert_eq!(sqlite3_errcode(db), SQLITE_TOOBIG);
        }
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_type(stmt, 0), SQLITE_NULL);
        assert_eq!(sqlite3_reset(stmt), SQLITE_OK);
        assert_eq!(
            sqlite3_bind_blob64(stmt, 2, ptr.cast(), u64::MAX, dtor),
            SQLITE_RANGE
        );
        assert_eq!(sqlite3_bind_text(stmt, 1, null(), -1, dtor), SQLITE_OK);
        assert_eq!(
            sqlite3_bind_blob64(stmt, 1, ptr.cast(), 1u64 << 32, dtor),
            SQLITE_TOOBIG
        );
        assert_eq!(
            sqlite3_bind_text(stmt, 1, usize::MAX as *const c_char, -1, SQLITE_TRANSIENT),
            SQLITE_MISUSE
        );
        assert_eq!(
            sqlite3_bind_blob64(
                stmt,
                1,
                (usize::MAX - 1) as *const c_void,
                12,
                SQLITE_STATIC
            ),
            SQLITE_MISUSE
        );
        let old = sqlite3_limit(db, LIMIT_LENGTH, 64);
        let limit = sqlite3_limit(db, LIMIT_LENGTH, -1);
        let input = vec![0u8; limit as usize + 1];
        assert_eq!(
            sqlite3_bind_blob64(stmt, 1, input.as_ptr().cast(), input.len() as u64, dtor),
            SQLITE_TOOBIG
        );
        sqlite3_limit(db, LIMIT_LENGTH, old);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(sqlite3_close(db), SQLITE_OK);
        assert_eq!(RELEASES.load(Ordering::SeqCst), 5);
    }
}

unsafe extern "win64" fn scalar(ctx: *mut c_void, argc: c_int, argv: *const *mut c_void) {
    if argc != 1 {
        sqlite3_result_error_code(ctx, SQLITE_MISUSE);
        return;
    }
    let which = sqlite3_value_int(argv.read_unaligned());
    let le = [0x9cu8, 0x41, 0, 0, 0, 0x42, 0, 0, 0];
    let be = [0x9cu8, 0, 0x41, 0x03, 0xa9, 0, 0];
    let p = le.as_ptr().add(1).cast();
    let q = be.as_ptr().add(1).cast();
    match which {
        1 => sqlite3_result_text16(ctx, p, -1, SQLITE_TRANSIENT),
        2 => sqlite3_result_text16le(ctx, p, 7, SQLITE_TRANSIENT),
        3 => sqlite3_result_text16be(ctx, q, -1, SQLITE_TRANSIENT),
        4 => sqlite3_result_text64(ctx, c"abc".as_ptr(), 3, SQLITE_TRANSIENT, UTF8_ZT as u8),
        5 => sqlite3_result_blob64(ctx, p, 0, SQLITE_TRANSIENT),
        6 => sqlite3_result_text64(
            ctx,
            p.cast(),
            u64::MAX,
            SQLITE_TRANSIENT,
            SQLITE_UTF16 as u8,
        ),
        7 => sqlite3_result_blob64(ctx, p, u64::MAX, SQLITE_TRANSIENT),
        8 => sqlite3_result_error16(ctx, p, -1),
        9 => sqlite3_result_text(ctx, usize::MAX as *const c_char, -1, SQLITE_TRANSIENT),
        _ => sqlite3_result_null(ctx),
    }
}

#[test]
fn scalar_results_propagate_long_lengths_encoding_and_null_without_truncation() {
    unsafe {
        let db = open();
        assert_eq!(
            sqlite3_create_function_v2(
                db,
                c"guest_value".as_ptr(),
                1,
                SQLITE_UTF8,
                null_mut(),
                callback(scalar as *const ()),
                0,
                0,
                0
            ),
            SQLITE_OK
        );
        let stmt=prepare(db,c"SELECT guest_value(1),guest_value(2),guest_value(3),guest_value(4),guest_value(5),guest_value(0)");
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(text(stmt, 0), b"A");
        assert_eq!(text(stmt, 1), b"A\0B");
        assert_eq!(text(stmt, 2), "AΩ".as_bytes());
        assert_eq!(text(stmt, 3), b"abc");
        assert_eq!(sqlite3_column_type(stmt, 4), SQLITE_BLOB);
        assert_eq!(sqlite3_column_bytes(stmt, 4), 0);
        assert_eq!(sqlite3_column_type(stmt, 5), SQLITE_NULL);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        for (index, rc) in [
            (6, SQLITE_TOOBIG),
            (7, SQLITE_TOOBIG),
            (8, SQLITE_ERROR),
            (9, SQLITE_MISUSE),
        ] {
            let stmt = prepare(db, c"SELECT guest_value(?1)");
            assert_eq!(sqlite3_bind_int(stmt, 1, index), SQLITE_OK);
            assert_eq!(sqlite3_step(stmt), rc);
            if index == 8 {
                assert_eq!(CStr::from_ptr(sqlite3_errmsg(db)), c"A");
            }
            assert_eq!(sqlite3_finalize(stmt), rc);
        }
        assert_eq!(sqlite3_close(db), SQLITE_OK);
    }
}

#[test]
fn prepare16_maps_unaligned_sql_tail_back_to_its_guest_offset() {
    unsafe {
        let db = open();
        let sql = "SELECT 'Ω'; SELECT 2";
        let bytes: Vec<_> = [0xff]
            .into_iter()
            .chain(sql.encode_utf16().chain([0]).flat_map(u16::to_le_bytes))
            .collect();
        let guest = bytes.as_ptr().add(1).cast::<c_void>();
        let mut stmt = null_mut();
        let mut tail = null();
        assert_eq!(
            sqlite3_prepare16_v2(db, guest, -1, &mut stmt, &mut tail),
            SQLITE_OK
        );
        assert_eq!(
            tail as usize - guest as usize,
            "SELECT 'Ω';".encode_utf16().count() * 2
        );
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(text(stmt, 0), "Ω".as_bytes());
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(
            sqlite3_prepare16_v2(db, usize::MAX as *const c_void, -1, &mut stmt, &mut tail),
            SQLITE_MISUSE
        );
        assert!(stmt.is_null());
        assert_eq!(sqlite3_close(db), SQLITE_OK);
    }
}
