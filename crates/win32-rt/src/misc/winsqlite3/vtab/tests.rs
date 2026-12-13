// All tests use a private in-memory SQLite connection. Guest subclasses and
// the module table are deliberately one byte off natural alignment.
use super::*;
use std::ptr::null;

#[derive(Default)]
struct State {
    db: *mut c_void,
    module: *const c_void,
    releases: Cell<usize>,
    connects: Cell<usize>,
    disconnects: Cell<usize>,
    closes: Cell<usize>,
    in_list: Cell<bool>,
    rhs: Cell<bool>,
    distinct: Cell<bool>,
    conflict: Cell<c_int>,
    nochange: Cell<bool>,
    plan: Cell<*mut c_void>,
    reject: Cell<bool>,
    events: RefCell<Vec<(char, c_int)>>,
}

impl State {
    fn arg(&self) -> *mut c_void {
        std::ptr::from_ref(self).cast_mut().cast()
    }
}

unsafe fn state<'a>(table: *mut Header) -> &'a State {
    &*table.add(1).cast::<*const State>().read_unaligned()
}

unsafe extern "win64" fn free_aux(raw: *mut State) {
    let count = &(*raw).releases;
    count.set(count.get() + 1);
}

unsafe extern "win64" fn start(
    db: *mut c_void,
    aux: *const State,
    argc: c_int,
    argv: *const *const c_char,
    out: *mut *mut Header,
    err: *mut *mut c_char,
) -> c_int {
    let s = &*aux;
    if db != s.db
        || argc < 3
        || argv.is_null()
        || err.is_null()
        || sqlite3_close(db) != SQLITE_BUSY
        || sqlite3_close_v2(db) != SQLITE_BUSY
        || sqlite3_drop_modules(db, null()) != SQLITE_LOCKED
        || sqlite3_vtab_config(db, 1, 1) != SQLITE_OK
        || sqlite3_vtab_config(db, 2, 0) != SQLITE_OK
    {
        return SQLITE_ERROR;
    }
    let rc = sqlite3_declare_vtab(db, c"CREATE TABLE x(value INTEGER, label TEXT)".as_ptr());
    if rc != SQLITE_OK {
        return rc;
    }
    let raw = sqlite3_malloc((size_of::<Header>() + size_of::<usize>() + 1) as c_int);
    if raw.is_null() {
        return SQLITE_NOMEM;
    }
    let table = raw.byte_add(1).cast::<Header>();
    table.add(1).cast::<*const State>().write_unaligned(aux);
    out.write_unaligned(table);
    s.connects.set(s.connects.get() + 1);
    SQLITE_OK
}

unsafe extern "win64" fn stop(table: *mut Header) -> c_int {
    let s = state(table);
    s.disconnects.set(s.disconnects.get() + 1);
    sqlite3_free(table.cast::<c_void>().byte_sub(1));
    SQLITE_OK
}

unsafe extern "win64" fn plan(table: *mut Header, raw: *mut IndexInfo) -> c_int {
    let s = state(table);
    if addr_of!((*table).module).read_unaligned() != s.module {
        return SQLITE_MISUSE;
    }
    if s.reject.get() {
        addr_of_mut!((*table).error).write_unaligned(alloc_sqlite_cstring("plan rejected"));
        return SQLITE_ERROR;
    }
    let info = raw.read_unaligned();
    let p = raw.cast();
    s.plan.set(p);
    if sqlite3_vtab_distinct(p) != 0 {
        s.distinct.set(true);
    }
    if !sqlite3_vtab_collation(p, -1).is_null() || sqlite3_vtab_in(p, info.count, -1) != 0 {
        return SQLITE_ERROR;
    }
    let mut slot = [0xa5u8; 10];
    let out = slot.as_mut_ptr().add(1).cast::<*mut c_void>();
    if sqlite3_vtab_rhs_value(p, -1, out) != SQLITE_MISUSE || !out.read_unaligned().is_null() {
        return SQLITE_ERROR;
    }
    for i in 0..info.count {
        let term = info.constraints.add(i as usize).read_unaligned();
        if term.usable == 0 || term.op != 2 {
            continue;
        }
        if term.column == 0 && sqlite3_vtab_in(p, i, -1) != 0 {
            if sqlite3_vtab_in(p, i, 1) != 1 {
                return SQLITE_ERROR;
            }
            info.usage.add(i as usize).write_unaligned(Usage {
                argument: 1,
                omit: 1,
            });
            addr_of_mut!((*raw).number).write_unaligned(-42);
            addr_of_mut!((*raw).text).write_unaligned(c"list".as_ptr().cast_mut());
        } else if term.column == 1 {
            let collation = sqlite3_vtab_collation(p, i);
            if !collation.is_null()
                && CStr::from_ptr(collation)
                    .to_bytes()
                    .eq_ignore_ascii_case(b"nocase")
                && sqlite3_vtab_rhs_value(p, i, out) == SQLITE_OK
                && sqlite3_value_type(out.read_unaligned()) == SQLITE_TEXT
                && CStr::from_ptr(sqlite3_value_text(out.read_unaligned()).cast()) == c"OK"
            {
                s.rhs.set(true);
            }
        }
    }
    if (slot[0], slot[9]) != (0xa5, 0xa5) {
        return SQLITE_ERROR;
    }
    SQLITE_OK
}

#[repr(C)]
struct Rows {
    table: *mut Header,
    values: [i64; 3],
    position: usize,
    end: usize,
}

unsafe extern "win64" fn begin_scan(_table: *mut Header, out: *mut *mut Rows) -> c_int {
    let raw = sqlite3_malloc((size_of::<Rows>() + 1) as c_int);
    if raw.is_null() {
        return SQLITE_NOMEM;
    }
    out.write_unaligned(raw.byte_add(1).cast());
    SQLITE_OK
}

unsafe extern "win64" fn end_scan(rows: *mut Rows) -> c_int {
    let table = addr_of!((*rows).table).read_unaligned();
    let s = state(table);
    s.closes.set(s.closes.get() + 1);
    sqlite3_free(rows.cast::<c_void>().byte_sub(1));
    SQLITE_OK
}

unsafe extern "win64" fn scan(
    rows: *mut Rows,
    number: c_int,
    text: *const c_char,
    argc: c_int,
    argv: *mut *mut c_void,
) -> c_int {
    let table = addr_of!((*rows).table).read_unaligned();
    if addr_of!((*table).refs).read_unaligned() < 1 {
        return SQLITE_ERROR;
    }
    let mut current = Rows {
        table,
        values: [1, 2, 3],
        position: 0,
        end: 3,
    };
    if number == -42 {
        if argc != 1 || text.is_null() || CStr::from_ptr(text) != c"list" {
            return SQLITE_ERROR;
        }
        let value = argv.read_unaligned();
        let mut slot = [0x5au8; 10];
        let out = slot.as_mut_ptr().add(1).cast::<*mut c_void>();
        let mut rc = sqlite3_vtab_in_first(value, out);
        current.end = 0;
        while rc == SQLITE_OK && current.end < current.values.len() {
            current.values[current.end] = sqlite3_value_int64(out.read_unaligned());
            current.end += 1;
            rc = sqlite3_vtab_in_next(value, out);
        }
        if rc != SQLITE_DONE
            || !out.read_unaligned().is_null()
            || (slot[0], slot[9]) != (0x5a, 0x5a)
        {
            return SQLITE_ERROR;
        }
        state(table).in_list.set(true);
    }
    rows.write_unaligned(current);
    SQLITE_OK
}

unsafe extern "win64" fn advance(rows: *mut Rows) -> c_int {
    let p = addr_of_mut!((*rows).position);
    p.write_unaligned(p.read_unaligned() + 1);
    SQLITE_OK
}

unsafe extern "win64" fn done(rows: *mut Rows) -> c_int {
    let r = rows.read_unaligned();
    (r.position >= r.end) as c_int
}

unsafe extern "win64" fn read_column(rows: *mut Rows, ctx: *mut c_void, col: c_int) -> c_int {
    let r = rows.read_unaligned();
    if sqlite3_vtab_nochange(ctx) != 0 {
        state(r.table).nochange.set(true);
    } else if col == 0 {
        sqlite3_result_int64(ctx, r.values[r.position]);
    } else {
        sqlite3_result_text(ctx, c"ok".as_ptr(), -1, SQLITE_STATIC);
    }
    SQLITE_OK
}

unsafe extern "win64" fn read_rowid(rows: *mut Rows, id: *mut i64) -> c_int {
    let r = rows.read_unaligned();
    id.write_unaligned((1i64 << 32) + r.values[r.position]);
    SQLITE_OK
}

unsafe extern "win64" fn write_row(
    table: *mut Header,
    count: c_int,
    args: *mut *mut c_void,
    id: *mut i64,
) -> c_int {
    let s = state(table);
    let conflict = sqlite3_vtab_on_conflict(s.db);
    s.conflict.set(conflict);
    if count == 4 && sqlite3_value_type(args.read_unaligned()) == SQLITE_NULL {
        id.write_unaligned((1i64 << 32) + 7);
    }
    if conflict == 2 {
        if count != 4 || sqlite3_value_nochange(args.add(2).read_unaligned()) == 0 {
            return SQLITE_ERROR;
        }
        SQLITE_CONSTRAINT
    } else {
        SQLITE_OK
    }
}

unsafe extern "win64" fn times_ten(ctx: *mut c_void, argc: c_int, argv: *mut *mut c_void) {
    let s = sqlite3_user_data(ctx).cast::<State>();
    if argc == 1
        && !s.is_null()
        && (*s).db == sqlite3_context_db_handle(ctx)
        && sqlite3_close_v2((*s).db) == SQLITE_BUSY
    {
        sqlite3_result_int(ctx, 10 * sqlite3_value_int(argv.read_unaligned()));
    }
}

unsafe extern "win64" fn find(
    table: *mut Header,
    argc: c_int,
    name: *const c_char,
    function: *mut usize,
    aux: *mut *mut c_void,
) -> c_int {
    if argc != 1 || CStr::from_ptr(name) != c"score" {
        return 0;
    }
    function.write_unaligned(times_ten as *const () as usize);
    aux.write_unaligned(state(table).arg());
    1
}

fn callback(address: *const ()) -> usize {
    crate::register_native_va(address as u64, address as usize);
    address as usize
}

fn methods() -> GuestModule {
    callback(times_ten as *const ());
    GuestModule {
        version: 1,
        create: callback(start as *const ()),
        connect: callback(start as *const ()),
        best_index: callback(plan as *const ()),
        disconnect: callback(stop as *const ()),
        destroy: callback(stop as *const ()),
        open: callback(begin_scan as *const ()),
        close: callback(end_scan as *const ()),
        filter: callback(scan as *const ()),
        next: callback(advance as *const ()),
        eof: callback(done as *const ()),
        column: callback(read_column as *const ()),
        rowid: callback(read_rowid as *const ()),
        update: callback(write_row as *const ()),
        find_function: callback(find as *const ()),
        ..GuestModule::default()
    }
}

unsafe fn database() -> *mut c_void {
    let mut db = null_mut();
    assert_eq!(sqlite3_open(c":memory:".as_ptr(), &mut db), SQLITE_OK);
    db
}

unsafe fn execute(db: *mut c_void, sql: &CStr) -> c_int {
    sqlite3_exec(db, sql.as_ptr(), 0, null_mut(), null_mut())
}

unsafe fn prepare(db: *mut c_void, sql: &CStr) -> *mut c_void {
    let mut stmt = null_mut();
    assert_eq!(
        sqlite3_prepare_v2(db, sql.as_ptr(), -1, &mut stmt, null_mut()),
        SQLITE_OK,
        "{:?}",
        CStr::from_ptr(sqlite3_errmsg(db)),
    );
    stmt
}

#[test]
fn sqlite3_virtual_table_planner_and_unaligned_callbacks() {
    unsafe {
        let db = database();
        let mut raw = [0xa5u8; 162];
        let module = raw.as_mut_ptr().add(1).cast::<c_void>();
        let api = methods();
        std::ptr::copy_nonoverlapping(addr_of!(api).cast::<u8>(), module.cast(), 160);
        let s = State {
            db,
            module,
            ..State::default()
        };
        let create: unsafe extern "win64" fn(
            *mut c_void,
            *const c_char,
            *const c_void,
            *mut c_void,
        ) -> c_int =
            std::mem::transmute(crate::lookup("winsqlite3.dll", "sqlite3_create_module").unwrap());
        assert_eq!(create(db, c"sample".as_ptr(), module, s.arg()), SQLITE_OK);
        assert_eq!(
            sqlite3_overload_function(db, c"score".as_ptr(), 1),
            SQLITE_OK
        );
        let stmt = prepare(db, c"SELECT rowid,score(value) FROM sample WHERE value IN (3,1,3) AND label COLLATE NOCASE='OK' ORDER BY value");
        for value in [1, 3] {
            assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
            assert_eq!(sqlite3_column_int64(stmt, 0), (1i64 << 32) + value);
            assert_eq!(sqlite3_column_int64(stmt, 1), 10 * value);
        }
        assert_eq!(sqlite3_step(stmt), SQLITE_DONE);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(execute(db, c"SELECT DISTINCT label FROM sample"), SQLITE_OK);
        if sqlite3_libversion_number() >= 3_038_000 {
            assert!(s.in_list.get());
            assert!(s.rhs.get());
            assert!(s.distinct.get());
        }
        let mut out = s.arg();
        assert_eq!(
            sqlite3_vtab_rhs_value(s.plan.get(), 0, &mut out),
            SQLITE_MISUSE
        );
        assert!(out.is_null());
        assert!(sqlite3_vtab_collation(s.plan.get(), 0).is_null());
        assert_eq!(sqlite3_vtab_in_first(s.arg(), &mut out), SQLITE_ERROR);
        assert_eq!(sqlite3_vtab_in_next(s.arg(), null_mut()), SQLITE_MISUSE);
        assert_eq!(sqlite3_vtab_on_conflict(db), SQLITE_MISUSE);
        assert_eq!(sqlite3_vtab_config(db, 1, 1), SQLITE_MISUSE);
        assert_eq!(
            sqlite3_declare_vtab(db, c"CREATE TABLE t(a)".as_ptr()),
            SQLITE_MISUSE
        );
        assert_eq!(
            execute(db, c"INSERT OR REPLACE INTO sample VALUES (7,'a')"),
            SQLITE_OK
        );
        assert_eq!(s.conflict.get(), 5);
        assert_eq!(sqlite3_last_insert_rowid(db), (1i64 << 32) + 7);
        assert_eq!(
            execute(db, c"UPDATE OR IGNORE sample SET label='b'"),
            SQLITE_OK
        );
        assert_eq!(s.conflict.get(), 2);
        assert!(s.nochange.get());
        s.reject.set(true);
        let mut error = null_mut();
        assert_eq!(
            sqlite3_exec(
                db,
                c"SELECT * FROM sample".as_ptr(),
                0,
                null_mut(),
                &mut error
            ),
            SQLITE_ERROR
        );
        assert!(!error.is_null());
        assert_eq!(CStr::from_ptr(error), c"plan rejected");
        sqlite3_free(error.cast());
        assert_eq!(sqlite3_close(db), SQLITE_OK);
        assert_eq!(s.connects.get(), s.disconnects.get());
        assert!(s.closes.get() >= 3);
        assert_eq!((raw[0], raw[161]), (0xa5, 0xa5));
    }
}

#[test]
fn sqlite3_module_replacement_unregister_and_deferred_close() {
    unsafe {
        let db = database();
        let api = methods();
        let module = addr_of!(api).cast();
        let s = State {
            db,
            module,
            ..State::default()
        };
        let destructor = callback(free_aux as *const ());
        let name = c"sample".as_ptr();
        let set = || sqlite3_create_module_v2(db, name, module, s.arg(), destructor);
        assert_eq!(set(), SQLITE_OK);
        assert_eq!(set(), SQLITE_OK);
        assert_eq!(s.releases.get(), 1);
        assert_eq!(
            sqlite3_create_module(db, name, null(), null_mut()),
            SQLITE_OK
        );
        assert_eq!(s.releases.get(), 2);
        assert_eq!(execute(db, c"SELECT * FROM sample"), SQLITE_ERROR);
        assert_eq!(set(), SQLITE_OK);
        assert_eq!(
            execute(db, c"CREATE VIRTUAL TABLE t USING sample; DROP TABLE t"),
            SQLITE_OK
        );
        assert_eq!(s.disconnects.get(), 1);
        let stmt = prepare(db, c"SELECT value FROM sample");
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_close(db), SQLITE_BUSY);
        assert_eq!(sqlite3_close_v2(db), SQLITE_OK);
        assert_eq!(s.releases.get(), 2);
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_int(stmt, 0), 2);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(s.releases.get(), 3);
        assert_eq!(s.connects.get(), s.disconnects.get());
    }
}

#[test]
fn sqlite3_replaced_module_keeps_running_cursor_and_overload_alive() {
    unsafe {
        let db = database();
        let api = methods();
        let module = addr_of!(api).cast();
        let old = State {
            db,
            module,
            ..State::default()
        };
        let new = State {
            db,
            module,
            ..State::default()
        };
        let destructor = callback(free_aux as *const ());
        let register = |s: &State| {
            sqlite3_create_module_v2(db, c"sample".as_ptr(), module, s.arg(), destructor)
        };
        assert_eq!(register(&old), SQLITE_OK);
        assert_eq!(
            sqlite3_overload_function(db, c"score".as_ptr(), 1),
            SQLITE_OK
        );
        let stmt = prepare(db, c"SELECT score(value) FROM sample");
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_int(stmt, 0), 10);
        assert_eq!(register(&new), SQLITE_OK);
        assert_eq!(old.releases.get(), 0);
        assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
        assert_eq!(sqlite3_column_int(stmt, 0), 20);
        assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        assert_eq!(execute(db, c"SELECT value FROM sample"), SQLITE_OK);
        assert_eq!(new.connects.get(), 1);
        assert_eq!(sqlite3_drop_modules(db, null()), SQLITE_OK);
        assert_eq!(execute(db, c"SELECT * FROM sample"), SQLITE_ERROR);
        assert_eq!(sqlite3_close(db), SQLITE_OK);
        for s in [&old, &new] {
            assert_eq!(s.releases.get(), 1);
            assert_eq!(s.connects.get(), s.disconnects.get());
        }
    }
}

#[test]
fn sqlite3_distinct_create_method_and_failed_destroy_retry() {
    unsafe extern "win64" fn new_table(
        db: *mut c_void,
        aux: *const State,
        argc: c_int,
        argv: *const *const c_char,
        out: *mut *mut Header,
        err: *mut *mut c_char,
    ) -> c_int {
        (*aux).events.borrow_mut().push(('C', argc));
        start(db, aux, argc, argv, out, err)
    }
    unsafe extern "win64" fn try_destroy(table: *mut Header) -> c_int {
        if state(table).reject.replace(false) {
            return SQLITE_BUSY;
        }
        stop(table)
    }
    unsafe {
        let db = database();
        let api = GuestModule {
            create: callback(new_table as *const ()),
            destroy: callback(try_destroy as *const ()),
            ..methods()
        };
        let s = State {
            db,
            module: addr_of!(api).cast(),
            ..State::default()
        };
        assert_eq!(
            sqlite3_create_module(db, c"sample".as_ptr(), s.module, s.arg()),
            SQLITE_OK
        );
        // When xCreate and xConnect differ SQLite cannot implicitly connect.
        assert_eq!(execute(db, c"SELECT * FROM sample"), SQLITE_ERROR);
        assert_eq!(
            execute(db, c"CREATE VIRTUAL TABLE t USING sample(extra)"),
            SQLITE_OK
        );
        assert_eq!(*s.events.borrow(), [('C', 4)]);
        s.reject.set(true);
        assert_eq!(execute(db, c"DROP TABLE t"), SQLITE_BUSY);
        assert_eq!(execute(db, c"SELECT value FROM t"), SQLITE_OK);
        assert_eq!(execute(db, c"DROP TABLE t"), SQLITE_OK);
        assert_eq!(sqlite3_close(db), SQLITE_OK);
        assert_eq!(s.connects.get(), s.disconnects.get());
    }
}

#[test]
fn sqlite3_constructor_only_transfers_owned_error_messages() {
    unsafe extern "win64" fn reject(
        _db: *mut c_void,
        text: *mut c_char,
        _argc: c_int,
        _argv: *const *const c_char,
        _table: *mut *mut Header,
        error: *mut *mut c_char,
    ) -> c_int {
        error.write_unaligned(text);
        SQLITE_ERROR
    }
    unsafe {
        let db = database();
        let api = GuestModule {
            create: 0,
            connect: callback(reject as *const ()),
            ..methods()
        };
        for owned in [true, false] {
            let text = if owned {
                sqlite3_mprintf(c"rejected %d".as_ptr(), 7, 0, 0, 0, 0, 0)
            } else {
                c"foreign literal".as_ptr().cast_mut()
            };
            assert_eq!(
                sqlite3_create_module(db, c"reject".as_ptr(), addr_of!(api).cast(), text.cast()),
                SQLITE_OK
            );
            let mut message = null_mut();
            let rc = sqlite3_exec(
                db,
                c"SELECT * FROM reject".as_ptr(),
                0,
                null_mut(),
                &mut message,
            );
            assert_ne!(rc, SQLITE_OK);
            assert!(!message.is_null());
            if owned {
                assert_eq!(CStr::from_ptr(message), c"rejected 7");
            } else {
                assert_ne!(CStr::from_ptr(message), c"foreign literal");
            }
            sqlite3_free(message.cast());
        }
        assert_eq!(sqlite3_close(db), SQLITE_OK);
    }
}

#[test]
fn sqlite3_planner_distinguishes_borrowed_and_owned_strings() {
    unsafe extern "win64" fn owned(table: *mut Header, info: *mut IndexInfo) -> c_int {
        if state(table).reject.get() {
            addr_of_mut!((*table).error).write_unaligned(c"foreign literal".as_ptr().cast_mut());
            return SQLITE_ERROR;
        }
        let text = sqlite3_malloc64(5).cast::<c_char>();
        if text.is_null() {
            return SQLITE_NOMEM;
        }
        std::ptr::copy_nonoverlapping(c"plan".as_ptr(), text, 5);
        addr_of_mut!((*info).text).write_unaligned(text);
        addr_of_mut!((*info).free_text).write_unaligned(1);
        SQLITE_OK
    }
    unsafe extern "win64" fn borrowed(table: *mut Header, info: *mut IndexInfo) -> c_int {
        addr_of_mut!((*info).text).write_unaligned(c"plan".as_ptr().cast_mut());
        addr_of_mut!((*info).free_text).write_unaligned(state(table).reject.get() as c_int);
        SQLITE_OK
    }
    unsafe extern "win64" fn check(
        rows: *mut Rows,
        number: c_int,
        text: *const c_char,
        argc: c_int,
        argv: *mut *mut c_void,
    ) -> c_int {
        if text.is_null() || CStr::from_ptr(text) != c"plan" {
            return SQLITE_ERROR;
        }
        scan(rows, number, text, argc, argv)
    }
    unsafe {
        for method in [owned as *const (), borrowed as *const ()] {
            let db = database();
            let api = GuestModule {
                best_index: callback(method),
                filter: callback(check as *const ()),
                ..methods()
            };
            let s = State {
                db,
                module: addr_of!(api).cast(),
                ..State::default()
            };
            assert_eq!(
                sqlite3_create_module(db, c"sample".as_ptr(), s.module, s.arg()),
                SQLITE_OK
            );
            assert_eq!(execute(db, c"SELECT * FROM sample"), SQLITE_OK);
            s.reject.set(true);
            assert_ne!(execute(db, c"SELECT * FROM sample"), SQLITE_OK);
            assert_eq!(sqlite3_close(db), SQLITE_OK);
        }
    }
}

#[test]
fn sqlite3_shadow_methods_belong_to_their_own_module() {
    unsafe extern "win64" fn data(suffix: *const c_char) -> c_int {
        (CStr::from_ptr(suffix) == c"data") as c_int
    }
    unsafe extern "win64" fn index(suffix: *const c_char) -> c_int {
        (CStr::from_ptr(suffix) == c"idx") as c_int
    }
    unsafe {
        let db = database();
        let a = GuestModule {
            version: 3,
            shadow_name: callback(data as *const ()),
            ..methods()
        };
        let b = GuestModule {
            version: 3,
            shadow_name: callback(index as *const ()),
            ..methods()
        };
        let first = State {
            db,
            module: addr_of!(a).cast(),
            ..State::default()
        };
        let second = State {
            db,
            module: addr_of!(b).cast(),
            ..State::default()
        };
        assert_eq!(
            sqlite3_create_module(db, c"first".as_ptr(), first.module, first.arg()),
            SQLITE_OK
        );
        assert_eq!(
            sqlite3_create_module(db, c"second".as_ptr(), second.module, second.arg()),
            SQLITE_OK
        );
        assert_eq!(
            execute(
                db,
                c"CREATE TABLE v_data(x); CREATE TABLE w_data(x); CREATE TABLE w_idx(x);
            CREATE VIRTUAL TABLE v USING first; CREATE VIRTUAL TABLE w USING second;"
            ),
            SQLITE_OK
        );
        if sqlite3_libversion_number() >= 3_037_000 {
            let stmt = prepare(
                db,
                c"SELECT name FROM pragma_table_list WHERE type='shadow' ORDER BY name",
            );
            for expected in [c"v_data", c"w_idx"] {
                assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
                assert_eq!(
                    CStr::from_ptr(sqlite3_column_text(stmt, 0).cast()),
                    expected
                );
            }
            assert_eq!(sqlite3_step(stmt), SQLITE_DONE);
            assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
        }
        assert_eq!(sqlite3_close(db), SQLITE_OK);
    }
}

#[test]
fn sqlite3_virtual_table_transaction_savepoints_rename_and_integrity() {
    macro_rules! event {
        ($name:ident, $tag:literal) => {
            unsafe extern "win64" fn $name(table: *mut Header) -> c_int {
                state(table).events.borrow_mut().push(($tag, 0));
                SQLITE_OK
            }
        };
        ($name:ident, $tag:literal, level) => {
            unsafe extern "win64" fn $name(table: *mut Header, level: c_int) -> c_int {
                state(table).events.borrow_mut().push(($tag, level));
                SQLITE_OK
            }
        };
    }
    event!(started, 'B');
    event!(synced, 'S');
    event!(committed, 'C');
    event!(rolled_back, 'R');
    event!(saved, 's', level);
    event!(restored, 'r', level);
    event!(released, 'e', level);
    unsafe extern "win64" fn renamed(table: *mut Header, name: *const c_char) -> c_int {
        if CStr::from_ptr(name) != c"renamed" {
            return SQLITE_ERROR;
        }
        state(table).events.borrow_mut().push(('N', 0));
        SQLITE_OK
    }
    unsafe extern "win64" fn checked(
        table: *mut Header,
        schema: *const c_char,
        name: *const c_char,
        quick: c_int,
        error: *mut *mut c_char,
    ) -> c_int {
        if CStr::from_ptr(schema) != c"main" || CStr::from_ptr(name) != c"renamed" || quick != 0 {
            return SQLITE_ERROR;
        }
        error.write_unaligned(if state(table).reject.get() {
            usize::MAX as *mut c_char
        } else {
            alloc_sqlite_cstring("reported by xIntegrity")
        });
        SQLITE_OK
    }
    unsafe {
        let db = database();
        let mut api = GuestModule {
            version: 4,
            begin: callback(started as *const ()),
            sync: callback(synced as *const ()),
            commit: callback(committed as *const ()),
            rollback: callback(rolled_back as *const ()),
            savepoint: callback(saved as *const ()),
            rollback_to: callback(restored as *const ()),
            release: callback(released as *const ()),
            rename: callback(renamed as *const ()),
            integrity: callback(checked as *const ()),
            ..methods()
        };
        if !integrity_available() {
            let aux = State::default();
            assert_eq!(
                sqlite3_create_module_v2(
                    db,
                    c"sample".as_ptr(),
                    addr_of!(api).cast(),
                    aux.arg(),
                    callback(free_aux as *const ()),
                ),
                SQLITE_ERROR
            );
            assert_eq!(aux.releases.get(), 1);
            api.integrity = 0;
        }
        let s = State {
            db,
            module: addr_of!(api).cast(),
            ..State::default()
        };
        assert_eq!(
            sqlite3_create_module(db, c"sample".as_ptr(), s.module, s.arg()),
            SQLITE_OK
        );
        assert_eq!(
            execute(db, c"CREATE VIRTUAL TABLE t USING sample"),
            SQLITE_OK
        );
        s.events.borrow_mut().clear();
        assert_eq!(
            execute(
                db,
                c"BEGIN; INSERT INTO t VALUES(1,'a'); SAVEPOINT sp;
            ROLLBACK TO sp; RELEASE sp; COMMIT; BEGIN; INSERT INTO t VALUES(2,'b'); ROLLBACK;"
            ),
            SQLITE_OK
        );
        assert_eq!(
            *s.events.borrow(),
            [
                ('B', 0),
                ('s', 0),
                ('r', 0),
                ('e', 0),
                ('S', 0),
                ('C', 0),
                ('B', 0),
                ('R', 0)
            ]
        );
        assert_eq!(execute(db, c"ALTER TABLE t RENAME TO renamed"), SQLITE_OK);
        assert!(s.events.borrow().contains(&('N', 0)));
        if integrity_available() {
            let stmt = prepare(db, c"PRAGMA integrity_check");
            assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
            assert_eq!(
                CStr::from_ptr(sqlite3_column_text(stmt, 0).cast()),
                c"reported by xIntegrity"
            );
            assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
            // Invalid xIntegrity output must not become a clean report.
            s.reject.set(true);
            let stmt = prepare(db, c"PRAGMA integrity_check");
            assert_eq!(sqlite3_step(stmt), SQLITE_MISUSE);
            assert_eq!(sqlite3_finalize(stmt), SQLITE_MISUSE);
        }
        assert_eq!(sqlite3_close(db), SQLITE_OK);
    }
}

#[test]
fn sqlite3_invalid_module_rejected_before_installation() {
    unsafe {
        let db = database();
        let s = State::default();
        let destructor = callback(free_aux as *const ());
        let mut api = methods();
        let name = c"invalid".as_ptr();
        api.version = 5;
        assert_eq!(
            sqlite3_create_module_v2(db, name, addr_of!(api).cast(), s.arg(), destructor),
            SQLITE_MISUSE
        );
        api.version = 1;
        api.open = usize::MAX;
        assert_eq!(
            sqlite3_create_module_v2(db, name, addr_of!(api).cast(), s.arg(), destructor),
            SQLITE_MISUSE
        );
        assert_eq!(
            sqlite3_create_module(db, name, usize::MAX as *const c_void, null_mut()),
            SQLITE_MISUSE
        );
        assert_eq!(
            sqlite3_create_module(db, usize::MAX as *const c_char, null(), null_mut()),
            SQLITE_MISUSE
        );
        assert_eq!(
            sqlite3_create_module(usize::MAX as *mut c_void, name, null(), null_mut()),
            SQLITE_MISUSE
        );
        assert_eq!(s.releases.get(), 2);
        assert_eq!(execute(db, c"SELECT * FROM invalid"), SQLITE_ERROR);
        assert_eq!(sqlite3_close(db), SQLITE_OK);
    }
}
