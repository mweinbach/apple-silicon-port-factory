use super::*;
use std::cell::Cell;
use std::ptr::{addr_of, null_mut};

#[derive(Default)]
struct State {
    releases: Cell<usize>,
    scans: Cell<usize>,
    visits: Cell<usize>,
    current: Cell<*mut GuestInfo>,
    fail: Cell<bool>,
}

impl State {
    fn raw(&self) -> *mut c_void {
        std::ptr::from_ref(self).cast_mut().cast()
    }
}

fn callback(address: *const ()) -> usize {
    crate::register_native_va(address as u64, address as usize);
    address as usize
}

unsafe extern "win64" fn release(raw: *const State) {
    let count = &(*raw).releases;
    count.set(count.get() + 1);
}

unsafe extern "win64" fn cleanup(raw: *const State) {
    let s = &*raw;
    s.scans.set(s.scans.get() + 1);
    s.current.set(null_mut());
}

unsafe fn record(info: *mut GuestInfo) -> c_int {
    let s = &*addr_of!((*info).context).read_unaligned().cast::<State>();
    let user = addr_of_mut!((*info).user);
    let delete = addr_of_mut!((*info).delete_user);
    let cleanup = cleanup as *const () as usize;
    if user.read_unaligned().is_null() {
        if delete.read_unaligned() != 0 || !s.current.get().is_null() {
            return SQLITE_ERROR;
        }
        user.write_unaligned(s.raw());
        delete.write_unaligned(cleanup);
        s.current.set(info);
    } else if user.read_unaligned() != s.raw()
        || delete.read_unaligned() != cleanup
        || s.current.get() != info
    {
        return SQLITE_ERROR;
    }
    s.visits.set(s.visits.get() + 1);
    if s.fail.get() {
        SQLITE_ABORT
    } else {
        SQLITE_OK
    }
}

unsafe extern "win64" fn contains(
    p: *mut GuestInfo,
    n: c_int,
    coords: *const f64,
    result: *mut c_int,
) -> c_int {
    if n != 2 || addr_of!((*p).parameter_count).read_unaligned() != 1 {
        return SQLITE_ERROR;
    }
    let point = addr_of!((*p).parameters).read_unaligned().read_unaligned();
    result.write_unaligned(
        (coords.read_unaligned() <= point && point <= coords.add(1).read_unaligned()) as c_int,
    );
    record(p)
}

unsafe extern "win64" fn ranked(p: *mut GuestInfo) -> c_int {
    let info = p.read_unaligned();
    if info.parameter_count != 1
        || info.coordinate_count != 2
        || info.queue.is_null()
        || info.max_level < 1
        || sqlite3_value_int(info.sql_parameters.read_unaligned()) != 3
    {
        return SQLITE_ERROR;
    }
    let low = info.coordinates.read_unaligned();
    let threshold = info.parameters.read_unaligned();
    let within = if info.level > 0 {
        1
    } else if low >= threshold {
        2
    } else {
        0
    };
    addr_of_mut!((*p).within).write_unaligned(within);
    addr_of_mut!((*p).score).write_unaligned(20.0 - low);
    record(p)
}

unsafe fn database() -> *mut c_void {
    let mut db = null_mut();
    assert_eq!(sqlite3_open(c":memory:".as_ptr(), &mut db), SQLITE_OK);
    let sql = c"CREATE VIRTUAL TABLE boxes USING rtree(id,lo,hi); INSERT INTO boxes VALUES(1,1,2),(2,4,5),(3,8,9);";
    assert_eq!(
        sqlite3_exec(db, sql.as_ptr(), 0, null_mut(), null_mut()),
        SQLITE_OK
    );
    callback(cleanup as *const ());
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

#[test]
fn sqlite3_rtree_geometry_preserves_context_and_cleanup_after_errors() {
    unsafe {
        let db = database();
        let s = State::default();
        let cb = callback(contains as *const ());
        let name = c"contains_point".as_ptr();
        assert_eq!(
            sqlite3_rtree_geometry_callback(db, name, 0, s.raw()),
            SQLITE_MISUSE
        );
        assert_eq!(
            sqlite3_rtree_geometry_callback(db, name, cb, s.raw()),
            SQLITE_OK
        );
        let sql = c"SELECT id FROM boxes WHERE id MATCH contains_point(4.5)";
        let stmt = prepare(db, sql);
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_int(stmt, 0), 2);
        assert_eq!(sqlite3_step(stmt), SQLITE_DONE);
        assert_eq!(sqlite3_reset(stmt), SQLITE_OK);
        assert_eq!(s.visits.get(), 3);
        assert_eq!(s.scans.get(), 1);
        s.fail.set(true);
        assert_eq!(sqlite3_step(stmt), SQLITE_ABORT);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_ABORT);
        assert_eq!(s.scans.get(), 2);
        s.fail.set(false);
        // Exceed a leaf node to exercise queue and coordinate copies for
        // an interior node as well as a matching record.
        let more = c"WITH RECURSIVE n(i) AS (VALUES(11) UNION ALL SELECT i+1 FROM n WHERE i<310)
            INSERT INTO boxes SELECT i, i, i+1 FROM n;";
        assert_eq!(
            sqlite3_exec(db, more.as_ptr(), 0, null_mut(), null_mut()),
            SQLITE_OK
        );
        let stmt = prepare(
            db,
            c"SELECT id FROM boxes WHERE id MATCH contains_point(207.25)",
        );
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_int(stmt, 0), 207);
        assert_eq!(sqlite3_step(stmt), SQLITE_DONE);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(s.scans.get(), 3);
        assert_eq!(sqlite3_close(db), SQLITE_OK);
    }
}

#[test]
fn sqlite3_rtree_scoring_replacement_and_busy_destructors() {
    unsafe {
        let db = database();
        let s = State::default();
        let cb = callback(ranked as *const ());
        let destroy = callback(release as *const ());
        let set: unsafe extern "win64" fn(
            *mut c_void,
            *const c_char,
            usize,
            *mut c_void,
            usize,
        ) -> c_int = std::mem::transmute(
            crate::lookup("winsqlite3.dll", "sqlite3_rtree_query_callback").unwrap(),
        );
        let rejected = State::default();
        let long = CString::new("x".repeat(256)).unwrap();
        assert_eq!(
            set(db, long.as_ptr(), cb, rejected.raw(), destroy),
            SQLITE_MISUSE
        );
        assert_eq!(
            set(db, c"bad".as_ptr(), usize::MAX, rejected.raw(), destroy),
            SQLITE_MISUSE
        );
        assert_eq!(rejected.releases.get(), 2);
        let register = || set(db, c"ranked".as_ptr(), cb, s.raw(), destroy);
        assert_eq!(register(), SQLITE_OK);
        assert_eq!(register(), SQLITE_OK);
        assert_eq!(s.releases.get(), 1);
        let stmt = prepare(db, c"SELECT id FROM boxes WHERE id MATCH ranked(3)");
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_int(stmt, 0), 3);
        assert_eq!(register(), SQLITE_BUSY);
        assert_eq!(s.releases.get(), 2);
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_int(stmt, 0), 2);
        assert_eq!(sqlite3_close_v2(db), SQLITE_OK);
        assert_eq!(s.releases.get(), 2);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(s.scans.get(), 1);
        assert_eq!(s.releases.get(), 3);
    }
}

#[test]
fn sqlite3_rtree_callbacks_cannot_recursively_close_their_connection() {
    #[derive(Default)]
    struct Guard {
        db: *mut c_void,
        other: *mut c_void,
        cleanup: Cell<c_int>,
        destroy: Cell<c_int>,
    }
    unsafe extern "win64" fn during_match(info: *mut GuestInfo) -> c_int {
        let raw = addr_of!((*info).context).read_unaligned();
        let state = &*raw.cast::<Guard>();
        if sqlite3_close_v2(state.db) != SQLITE_BUSY {
            return SQLITE_ERROR;
        }
        if addr_of!((*info).user).read_unaligned().is_null() {
            // The guard only applies to a database in the callback stack.
            if sqlite3_close(state.other) != SQLITE_OK {
                return SQLITE_ERROR;
            }
            addr_of_mut!((*info).user).write_unaligned(raw);
            addr_of_mut!((*info).delete_user).write_unaligned(end_match as *const () as usize);
        }
        addr_of_mut!((*info).within).write_unaligned(2);
        addr_of_mut!((*info).score).write_unaligned(0.0);
        SQLITE_OK
    }
    unsafe extern "win64" fn end_match(raw: *const Guard) {
        (*raw).cleanup.set(sqlite3_close_v2((*raw).db));
    }
    unsafe extern "win64" fn end_registration(raw: *const Guard) {
        (*raw).destroy.set(sqlite3_close((*raw).db));
    }
    unsafe {
        let db = database();
        let state = Guard {
            db,
            other: database(),
            ..Guard::default()
        };
        callback(end_match as *const ());
        assert_eq!(
            sqlite3_rtree_query_callback(
                db,
                c"guarded".as_ptr(),
                callback(during_match as *const ()),
                std::ptr::from_ref(&state).cast_mut().cast(),
                callback(end_registration as *const ()),
            ),
            SQLITE_OK
        );
        let stmt = prepare(db, c"SELECT count(*) FROM boxes WHERE id MATCH guarded()");
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_int(stmt, 0), 3);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(state.cleanup.get(), SQLITE_BUSY);
        assert_eq!(sqlite3_close(db), SQLITE_OK);
        assert_eq!(state.destroy.get(), SQLITE_BUSY);
    }
}

// Use a private SQLite tag as a guest type name. The two namespaces must
// remain distinct even when the guest and SQLite use identical spelling.
unsafe extern "win64" fn make_pointer(ctx: *mut c_void, _argc: c_int, _args: *mut *mut c_void) {
    sqlite3_result_pointer(
        ctx,
        sqlite3_user_data(ctx),
        c"RtreeMatchArg".as_ptr(),
        release as *const () as usize,
    );
}

unsafe extern "win64" fn check_pointer(ctx: *mut c_void, _argc: c_int, args: *mut *mut c_void) {
    let value = args.read_unaligned();
    let pointer = sqlite3_value_pointer(value, c"RtreeMatchArg".as_ptr());
    let valid = sqlite3_value_type(value) == SQLITE_NULL
        && sqlite3_value_pointer(value, c"rtreematcharg".as_ptr()).is_null();
    let result = if valid && pointer == sqlite3_user_data(ctx) {
        1
    } else if valid && pointer.is_null() {
        0
    } else {
        -1
    };
    sqlite3_result_int(ctx, result);
}

#[test]
fn sqlite3_guest_pointer_tags_and_destructors_are_isolated_from_rtree() {
    unsafe {
        let db = database();
        let s = State::default();
        let destructor = callback(release as *const ());
        let failed = State::default();
        assert_eq!(
            sqlite3_bind_pointer(null_mut(), 1, failed.raw(), c"T".as_ptr(), destructor),
            SQLITE_MISUSE
        );
        sqlite3_result_pointer(null_mut(), failed.raw(), c"T".as_ptr(), destructor);
        assert_eq!(failed.releases.get(), 2);
        for (name, count, function) in [
            (c"make_pointer", 0, callback(make_pointer as *const ())),
            (c"check_pointer", 1, callback(check_pointer as *const ())),
        ] {
            assert_eq!(
                sqlite3_create_function(
                    db,
                    name.as_ptr(),
                    count,
                    SQLITE_UTF8,
                    s.raw(),
                    function,
                    0,
                    0
                ),
                SQLITE_OK
            );
        }
        assert_eq!(
            sqlite3_rtree_geometry_callback(
                db,
                c"geom".as_ptr(),
                callback(contains as *const ()),
                s.raw()
            ),
            SQLITE_OK
        );
        let stmt = prepare(db, c"SELECT check_pointer(?1), check_pointer(make_pointer()), check_pointer(geom(4.5)), ?1 IS NULL");
        let bind =
            |i| sqlite3_bind_pointer(stmt, i, s.raw(), c"RtreeMatchArg".as_ptr(), destructor);
        assert_eq!(bind(2), SQLITE_RANGE);
        assert_eq!(s.releases.get(), 1);
        assert_eq!(bind(1), SQLITE_OK);
        assert_eq!(bind(1), SQLITE_OK);
        assert_eq!(s.releases.get(), 2);
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_int(stmt, 0), 1);
        assert_eq!(sqlite3_column_int(stmt, 1), 1);
        assert_eq!(sqlite3_column_int(stmt, 2), 0);
        assert_eq!(sqlite3_column_int(stmt, 3), 1);
        assert_eq!(sqlite3_reset(stmt), SQLITE_OK);
        assert_eq!(s.releases.get(), 3);
        assert_eq!(sqlite3_clear_bindings(stmt), SQLITE_OK);
        assert_eq!(s.releases.get(), 4);
        assert_eq!(bind(1), SQLITE_OK);
        assert_eq!(sqlite3_close_v2(db), SQLITE_OK);
        assert_eq!(s.releases.get(), 4);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(s.releases.get(), 5);
    }
}
