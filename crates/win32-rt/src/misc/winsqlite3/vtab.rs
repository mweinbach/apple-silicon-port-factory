// ABI and semantics checked against Wine 12.0-rc2 dlls/winsqlite3/winsqlite3.spec
// (Wine project authors, LGPL-2.1-or-later), include/winsqlite/winsqlite3.h
// and libs/sqlite3/sqlite3.c (SQLite 3.54.1, public domain).
//!
//! SQLite owns a native registration, table and cursor. The guest owns its
//! extended sqlite3_vtab and sqlite3_vtab_cursor objects. Never install a
//! guest vtable into SQLite or expose native callback addresses to the guest.

use super::*;
use crate::kernel32::memory::inaccessible;
use std::cell::{Cell, RefCell};
use std::mem::offset_of;
use std::ptr::{addr_of, addr_of_mut, null_mut};
use std::sync::Weak;

type Constructor = unsafe extern "C" fn(
    *mut c_void,
    *mut Registration,
    c_int,
    *const *const c_char,
    *mut *mut Table,
    *mut *mut c_char,
) -> c_int;
type TableMethod = unsafe extern "C" fn(*mut Table) -> c_int;
type CursorMethod = unsafe extern "C" fn(*mut Cursor) -> c_int;
type Savepoint = unsafe extern "C" fn(*mut Table, c_int) -> c_int;
type Scalar = unsafe extern "C" fn(*mut c_void, c_int, *mut *mut c_void);
type ShadowName = unsafe extern "C" fn(*const c_char) -> c_int;

// Same field order and pointer sizes on Win64 and Darwin. Guest addresses
// are data. Only the separately built NativeModule contains function pointers.
macro_rules! module_layout {
    ($($name:ident : $ty:ty),+ $(,)?) => {
        #[repr(C)]
        #[derive(Default)]
        struct GuestModule {
            version: c_int,
            $($name: usize,)+
        }
        #[repr(C)]
        struct NativeModule {
            version: c_int,
            $($name: Option<$ty>,)+
        }
        impl GuestModule {
            fn valid_addresses(&self) -> bool {
                $( (self.$name == 0 || callable(self.$name)) )&&+
            }
        }
    };
}

module_layout! {
    create: Constructor,
    connect: Constructor,
    best_index: unsafe extern "C" fn(*mut Table, *mut IndexInfo) -> c_int,
    disconnect: TableMethod,
    destroy: TableMethod,
    open: unsafe extern "C" fn(*mut Table, *mut *mut Cursor) -> c_int,
    close: CursorMethod,
    filter: unsafe extern "C" fn(*mut Cursor, c_int, *const c_char, c_int, *mut *mut c_void) -> c_int,
    next: CursorMethod,
    eof: CursorMethod,
    column: unsafe extern "C" fn(*mut Cursor, *mut c_void, c_int) -> c_int,
    rowid: unsafe extern "C" fn(*mut Cursor, *mut i64) -> c_int,
    update: unsafe extern "C" fn(*mut Table, c_int, *mut *mut c_void, *mut i64) -> c_int,
    begin: TableMethod,
    sync: TableMethod,
    commit: TableMethod,
    rollback: TableMethod,
    find_function: unsafe extern "C" fn(*mut Table, c_int, *const c_char, *mut Option<Scalar>, *mut *mut c_void) -> c_int,
    rename: unsafe extern "C" fn(*mut Table, *const c_char) -> c_int,
    savepoint: Savepoint,
    release: Savepoint,
    rollback_to: Savepoint,
    shadow_name: ShadowName,
    integrity: unsafe extern "C" fn(*mut Table, *const c_char, *const c_char, c_int, *mut *mut c_char) -> c_int,
}

struct Registration {
    native: NativeModule,
    guest: GuestModule,
    original: *const c_void,
    db: *mut c_void,
    aux: *mut c_void,
    destructor: usize,
    released: Arc<AtomicBool>,
    _shadow: Option<Arc<Shadow>>,
}

// Unlike every other sqlite3_module method, xShadowName receives only a
// suffix. Bind the omitted context to a static native entry point. No JIT
// or executable allocation is needed. Distinct modules can share a slot
// when both the connection and guest function match. SQLite retains the
// slot through its Registration, including deferred module destruction.
struct Shadow {
    db: usize,
    method: usize,
    entry: ShadowName,
}

macro_rules! shadow_entries {
    ($($i:literal),*) => { [$(shadow_name::<$i>),*] };
}

const SHADOW_ENTRIES: [ShadowName; 32] = shadow_entries![
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31
];
static SHADOWS: Mutex<[Weak<Shadow>; SHADOW_ENTRIES.len()]> =
    Mutex::new([const { Weak::new() }; SHADOW_ENTRIES.len()]);

fn acquire_shadow(db: usize, method: usize) -> Option<Arc<Shadow>> {
    let mut slots = SHADOWS.lock().unwrap_or_else(|e| e.into_inner());
    for active in slots.iter().filter_map(Weak::upgrade) {
        if active.db == db && active.method == method {
            return Some(active);
        }
    }
    let i = slots.iter().position(|slot| slot.strong_count() == 0)?;
    let target = Arc::new(Shadow {
        db,
        method,
        entry: SHADOW_ENTRIES[i],
    });
    slots[i] = Arc::downgrade(&target);
    Some(target)
}

unsafe extern "C" fn shadow_name<const I: usize>(suffix: *const c_char) -> c_int {
    let target = SHADOWS.lock().unwrap_or_else(|e| e.into_inner())[I].upgrade();
    let Some(target) = target else { return 0 };
    with_busy(target.db as *mut c_void, || {
        crate::call_guest8(target.method, suffix as u64, 0, 0, 0, 0, 0, 0, 0) as c_int
    })
}

// Only these prefixes are part of the SQLite ABI. SQLite maintains refs
// and consumes error after a call. The guest may allocate an unaligned
// subclass, so read and write its prefix with unaligned operations.
#[repr(C)]
struct Header {
    module: *const c_void,
    refs: c_int,
    padding: u32,
    error: *mut c_char,
}

#[repr(C)]
struct Table {
    header: Header,
    guest: *mut Header,
    registration: *const Registration,
    functions: HashMap<(usize, usize), Arc<GuestFuncCtx>>,
}

#[repr(C)]
struct Cursor {
    table: *mut Table,
    guest: *mut c_void,
}

const _: () = {
    assert!(size_of::<GuestModule>() == 200);
    assert!(size_of::<NativeModule>() == 200);
    assert!(offset_of!(GuestModule, savepoint) == 160);
    assert!(offset_of!(GuestModule, shadow_name) == 184);
    assert!(offset_of!(GuestModule, integrity) == 192);
    assert!(size_of::<Header>() == 24);
    assert!(offset_of!(Header, error) == 16);
    assert!(offset_of!(Table, header) == 0);
    assert!(offset_of!(Cursor, table) == 0);
};

impl GuestModule {
    unsafe fn read(raw: *const c_void) -> Result<Self, c_int> {
        if inaccessible(raw as usize, size_of::<c_int>(), false).is_some() {
            return Err(SQLITE_MISUSE);
        }
        // Do not read beyond a previous version's last callback.
        let bytes = match raw.cast::<c_int>().read_unaligned() {
            0 | 1 => offset_of!(Self, savepoint),
            2 => offset_of!(Self, shadow_name),
            3 => offset_of!(Self, integrity),
            4 => size_of::<Self>(),
            _ => return Err(SQLITE_MISUSE),
        };
        if inaccessible(raw as usize, bytes, false).is_some() {
            return Err(SQLITE_MISUSE);
        }
        let mut copy = Self::default();
        std::ptr::copy_nonoverlapping(raw.cast::<u8>(), addr_of_mut!(copy).cast::<u8>(), bytes);
        if !copy.valid_addresses()
            || [
                copy.connect,
                copy.best_index,
                copy.disconnect,
                copy.open,
                copy.close,
                copy.filter,
                copy.next,
                copy.eof,
                copy.column,
                copy.rowid,
            ]
            .contains(&0)
        {
            return Err(SQLITE_MISUSE);
        }
        Ok(copy)
    }

    fn native(&self, shadow_name: Option<ShadowName>) -> NativeModule {
        NativeModule {
            version: self.version,
            // Pointer equality makes a module eligible for eponymous use.
            create: if self.create == 0 {
                None
            } else if self.create == self.connect {
                Some(connect)
            } else {
                Some(create)
            },
            connect: Some(connect),
            best_index: Some(best_index),
            disconnect: Some(disconnect),
            destroy: (self.destroy != 0).then_some(destroy),
            open: Some(open),
            close: Some(close),
            filter: Some(filter),
            next: Some(next),
            eof: Some(eof),
            column: Some(column),
            rowid: Some(rowid),
            update: (self.update != 0).then_some(update),
            begin: (self.begin != 0).then_some(begin),
            sync: (self.sync != 0).then_some(sync),
            commit: (self.commit != 0).then_some(commit),
            rollback: (self.rollback != 0).then_some(rollback),
            find_function: (self.find_function != 0).then_some(find_function),
            rename: (self.rename != 0).then_some(rename),
            savepoint: (self.savepoint != 0).then_some(savepoint),
            release: (self.release != 0).then_some(release),
            rollback_to: (self.rollback_to != 0).then_some(rollback_to),
            shadow_name,
            integrity: (self.integrity != 0).then_some(integrity),
        }
    }
}

thread_local! {
    // SQLite walks the module list during drop and takes a module reference
    // *after* xConnect returns. Those calls also need protection against
    // module-list mutation. No callback can recursively close its database.
    static CALLS: RefCell<Vec<(*mut c_void, bool)>> = const { RefCell::new(Vec::new()) };
    static ACTIVE: Cell<Invocation> = const { Cell::new(Invocation::Other) };
}

pub(super) fn in_callback(db: *mut c_void) -> bool {
    CALLS.with_borrow(|stack| stack.iter().any(|&(active, _)| active == db))
}

fn busy(db: *mut c_void) -> bool {
    CALLS.with_borrow(|stack| stack.contains(&(db, true)))
}

fn with_busy<T>(db: *mut c_void, action: impl FnOnce() -> T) -> T {
    guarded(db, true, action)
}

pub(super) fn during_callback<T>(db: *mut c_void, action: impl FnOnce() -> T) -> T {
    guarded(db, false, action)
}

fn guarded<T>(db: *mut c_void, protect_modules: bool, action: impl FnOnce() -> T) -> T {
    CALLS.with_borrow_mut(|stack| stack.push((db, protect_modules)));
    let rc = action();
    CALLS.with_borrow_mut(|stack| stack.pop());
    rc
}

pub(super) fn change_modules(db: *mut c_void, action: impl FnOnce() -> c_int) -> c_int {
    if busy(db) {
        SQLITE_LOCKED
    } else {
        with_busy(db, action)
    }
}

unsafe fn release_aux(destructor: usize, aux: *mut c_void) {
    if destructor != 0 {
        crate::call_guest8(destructor, aux as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe extern "C" fn release_registration(raw: *mut Registration) {
    let registration = Box::from_raw(raw);
    registration.released.store(true, Ordering::Release);
    with_busy(registration.db, || {
        release_aux(registration.destructor, registration.aux)
    });
}

unsafe fn integrity_available() -> bool {
    // SQLite 3.44.0 introduced the version-4 xIntegrity callback. A table
    // relying on it must not be registered if integrity_check would skip it.
    sqlite3_libversion_number() >= 3_044_000
        && sqlite3_compileoption_used(c"OMIT_INTEGRITY_CHECK".as_ptr()) == 0
}

pub(super) unsafe fn register(
    db: *mut c_void,
    name: *const c_char,
    module: *const c_void,
    aux: *mut c_void,
    destructor: usize,
) -> c_int {
    let connection = connections().registration(db);
    if destructor != 0 && !callable(destructor) {
        return SQLITE_MISUSE;
    }
    let _connection = match connection {
        Ok(pin) => pin,
        Err(rc) => {
            release_aux(destructor, aux);
            return rc;
        }
    };
    if !readable_sqlite_text(name) {
        release_aux(destructor, aux);
        return SQLITE_MISUSE;
    }
    type Register = unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *const NativeModule,
        *mut Registration,
        Option<unsafe extern "C" fn(*mut Registration)>,
    ) -> c_int;
    let Some(set) = sql_sym!("sqlite3_create_module_v2", Register) else {
        release_aux(destructor, aux);
        return SQLITE_ERROR;
    };
    if busy(db) {
        release_aux(destructor, aux);
        return SQLITE_LOCKED;
    }
    with_busy(db, || {
        if module.is_null() {
            // SQLite removes the previous registration and retains no pAux.
            let rc = set(db, name, std::ptr::null(), null_mut(), None);
            if rc != SQLITE_OK {
                release_aux(destructor, aux);
            }
            return rc;
        }
        let guest = match GuestModule::read(module) {
            Ok(guest) => guest,
            Err(rc) => {
                release_aux(destructor, aux);
                return rc;
            }
        };
        if guest.integrity != 0 && !integrity_available() {
            release_aux(destructor, aux);
            return SQLITE_ERROR;
        }
        let shadow = if guest.shadow_name == 0 {
            None
        } else {
            let Some(slot) = acquire_shadow(db as usize, guest.shadow_name) else {
                release_aux(destructor, aux);
                return SQLITE_NOMEM;
            };
            Some(slot)
        };
        let released = Arc::new(AtomicBool::new(false));
        let raw = Box::into_raw(Box::new(Registration {
            native: guest.native(shadow.as_ref().map(|s| s.entry)),
            guest,
            original: module,
            db,
            aux,
            destructor,
            released: Arc::clone(&released),
            _shadow: shadow,
        }));
        // SQLite's module reference count owns this allocation across
        // replacement, DROP, close_v2 with live statements, and OOM. An
        // API-armor MISUSE can exit before taking ownership. Check whether
        // the native library already ran its destructor before releasing.
        let rc = set(
            db,
            name,
            addr_of!((*raw).native),
            raw,
            Some(release_registration),
        );
        if rc == SQLITE_MISUSE && !released.load(Ordering::Acquire) {
            release_registration(raw);
        }
        rc
    })
}

#[derive(Clone, Copy)]
enum Invocation {
    Other,
    Constructor(*mut c_void),
    Plan {
        guest: *mut c_void,
        native: *mut IndexInfo,
    },
    Filter {
        argv: *mut *mut c_void,
        count: usize,
    },
    Column(*mut c_void),
    Update(*mut c_void),
}

fn during(invocation: Invocation, action: impl FnOnce() -> c_int) -> c_int {
    let previous = ACTIVE.replace(invocation);
    let rc = action();
    ACTIVE.set(previous);
    rc
}

pub(super) fn constructing(db: *mut c_void) -> bool {
    matches!(ACTIVE.get(), Invocation::Constructor(p) if p == db)
}

pub(super) fn updating(db: *mut c_void) -> bool {
    matches!(ACTIVE.get(), Invocation::Update(p) if p == db)
}

pub(super) fn reading_column(ctx: *mut c_void) -> bool {
    matches!(ACTIVE.get(), Invocation::Column(p) if p == ctx)
}

// xCreate/xConnect and xIntegrity can transfer an error string via char**.
// Marshal through a separate slot since SQLite frees even a failing
// xIntegrity's output. The guest never writes the native pointer directly.
unsafe fn return_message(out: *mut *mut c_char, text: *mut c_char, rc: c_int) -> c_int {
    match allocations::take_string(text) {
        Ok(message) => {
            out.write(message);
            rc
        }
        Err(code) => {
            out.write(null_mut());
            code
        }
    }
}

unsafe fn construct(
    registration: *mut Registration,
    callback: usize,
    argc: c_int,
    argv: *const *const c_char,
    table: *mut *mut Table,
    error: *mut *mut c_char,
) -> c_int {
    let db = (*registration).db;
    let mut guest: *mut Header = null_mut();
    let mut message = null_mut();
    let rc = with_busy(db, || {
        during(Invocation::Constructor(db), || {
            crate::call_guest8(
                callback,
                db as u64,
                (*registration).aux as u64,
                argc as u32 as u64,
                argv as u64,
                addr_of_mut!(guest) as u64,
                addr_of_mut!(message) as u64,
                0,
                0,
            ) as c_int
        })
    });
    // SQLite only consumes a constructor's message on failure. On success
    // its value is ignored and no ownership transfer occurs.
    if rc != SQLITE_OK {
        return return_message(error, message, rc);
    }
    if guest.is_null() || inaccessible(guest as usize, size_of::<Header>(), true).is_some() {
        return SQLITE_MISUSE;
    }
    guest.write_unaligned(Header {
        module: (*registration).original,
        refs: 0,
        padding: 0,
        error: null_mut(),
    });
    // SQLite initializes the native header immediately after success.
    table.write(Box::into_raw(Box::new(Table {
        header: Header {
            module: std::ptr::null(),
            refs: 0,
            padding: 0,
            error: null_mut(),
        },
        guest,
        registration,
        functions: HashMap::new(),
    })));
    SQLITE_OK
}

unsafe extern "C" fn create(
    _db: *mut c_void,
    registration: *mut Registration,
    argc: c_int,
    argv: *const *const c_char,
    table: *mut *mut Table,
    error: *mut *mut c_char,
) -> c_int {
    construct(
        registration,
        (*registration).guest.create,
        argc,
        argv,
        table,
        error,
    )
}

unsafe extern "C" fn connect(
    _db: *mut c_void,
    registration: *mut Registration,
    argc: c_int,
    argv: *const *const c_char,
    table: *mut *mut Table,
    error: *mut *mut c_char,
) -> c_int {
    construct(
        registration,
        (*registration).guest.connect,
        argc,
        argv,
        table,
        error,
    )
}

unsafe fn prepare_call(table: *mut Table) {
    let guest = (*table).guest;
    addr_of_mut!((*guest).refs).write_unaligned((*table).header.refs);
    if !(*table).header.error.is_null() {
        let message = allocations::returned_string((*table).header.error);
        addr_of_mut!((*guest).error).write_unaligned(message);
        (*table).header.error = null_mut();
    }
}

unsafe fn take_error(table: *mut Table) {
    // SQLite owns and frees zErrMsg. Leave the guest field empty so that
    // it cannot free a message that SQLite has already consumed.
    let error = addr_of_mut!((*(*table).guest).error);
    // Keep the method's own status if optional diagnostic text is invalid.
    // In that case SQLite can report its standard error without trying to
    // dereference or free the guest address.
    (*table).header.error = allocations::take_string(error.read_unaligned()).unwrap_or(null_mut());
    error.write_unaligned(null_mut());
}

unsafe fn invoke(
    table: *mut Table,
    callback: usize,
    receiver: *mut c_void,
    args: [u64; 4],
) -> c_int {
    prepare_call(table);
    let rc = during_callback((*(*table).registration).db, || {
        crate::call_guest8(
            callback,
            receiver as u64,
            args[0],
            args[1],
            args[2],
            args[3],
            0,
            0,
            0,
        ) as c_int
    });
    take_error(table);
    rc
}

unsafe fn finish(table: *mut Table, dropping: bool) -> c_int {
    let registration = (*table).registration;
    let callback = if dropping {
        (*registration).guest.destroy
    } else {
        (*registration).guest.disconnect
    };
    prepare_call(table);
    let rc = with_busy((*registration).db, || {
        crate::call_guest8(callback, (*table).guest as u64, 0, 0, 0, 0, 0, 0, 0) as c_int
    });
    if dropping && rc != SQLITE_OK {
        // A failed xDestroy leaves the table connected. SQLite can retry.
        take_error(table);
    } else {
        // The guest has freed its subclass. Never read it again.
        drop(Box::from_raw(table));
    }
    rc
}

unsafe extern "C" fn disconnect(table: *mut Table) -> c_int {
    finish(table, false)
}

unsafe extern "C" fn destroy(table: *mut Table) -> c_int {
    finish(table, true)
}

unsafe extern "C" fn open(table: *mut Table, out: *mut *mut Cursor) -> c_int {
    let callback = (*(*table).registration).guest.open;
    let mut guest: *mut c_void = null_mut();
    let rc = invoke(
        table,
        callback,
        (*table).guest.cast(),
        [addr_of_mut!(guest) as u64, 0, 0, 0],
    );
    if rc != SQLITE_OK {
        return rc;
    }
    if guest.is_null() || inaccessible(guest as usize, size_of::<usize>(), true).is_some() {
        return SQLITE_MISUSE;
    }
    guest.cast::<*mut Header>().write_unaligned((*table).guest);
    out.write(Box::into_raw(Box::new(Cursor { table, guest })));
    SQLITE_OK
}

unsafe extern "C" fn close(cursor: *mut Cursor) -> c_int {
    let cursor = Box::from_raw(cursor);
    let table = cursor.table;
    let callback = (*(*table).registration).guest.close;
    invoke(table, callback, cursor.guest, [0; 4])
}

unsafe extern "C" fn filter(
    cursor: *mut Cursor,
    index: c_int,
    text: *const c_char,
    argc: c_int,
    argv: *mut *mut c_void,
) -> c_int {
    let table = (*cursor).table;
    let callback = (*(*table).registration).guest.filter;
    let count = argc as usize;
    let mut values = if count == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(argv, count).to_vec()
    };
    during(Invocation::Filter { argv, count }, || {
        invoke(
            table,
            callback,
            (*cursor).guest,
            [
                index as u32 as u64,
                text as u64,
                argc as u32 as u64,
                if count == 0 {
                    argv
                } else {
                    values.as_mut_ptr()
                } as u64,
            ],
        )
    })
}

unsafe extern "C" fn next(cursor: *mut Cursor) -> c_int {
    let table = (*cursor).table;
    invoke(
        table,
        (*(*table).registration).guest.next,
        (*cursor).guest,
        [0; 4],
    )
}

unsafe extern "C" fn eof(cursor: *mut Cursor) -> c_int {
    let table = (*cursor).table;
    invoke(
        table,
        (*(*table).registration).guest.eof,
        (*cursor).guest,
        [0; 4],
    )
}

unsafe extern "C" fn column(cursor: *mut Cursor, ctx: *mut c_void, index: c_int) -> c_int {
    let table = (*cursor).table;
    let callback = (*(*table).registration).guest.column;
    during(Invocation::Column(ctx), || {
        invoke(
            table,
            callback,
            (*cursor).guest,
            [ctx as u64, index as u32 as u64, 0, 0],
        )
    })
}

unsafe extern "C" fn rowid(cursor: *mut Cursor, row: *mut i64) -> c_int {
    let table = (*cursor).table;
    let callback = (*(*table).registration).guest.rowid;
    invoke(table, callback, (*cursor).guest, [row as u64, 0, 0, 0])
}

unsafe extern "C" fn update(
    table: *mut Table,
    count: c_int,
    argv: *mut *mut c_void,
    row: *mut i64,
) -> c_int {
    let registration = (*table).registration;
    during(Invocation::Update((*registration).db), || {
        invoke(
            table,
            (*registration).guest.update,
            (*table).guest.cast(),
            [count as u32 as u64, argv as u64, row as u64, 0],
        )
    })
}

macro_rules! transaction {
    ($($name:ident),+) => {$(
        unsafe extern "C" fn $name(table: *mut Table) -> c_int {
            invoke(table, (*(*table).registration).guest.$name, (*table).guest.cast(), [0; 4])
        }
    )+};
}
transaction!(begin, sync, commit, rollback);

macro_rules! checkpoint {
    ($($name:ident),+) => {$(
        unsafe extern "C" fn $name(table: *mut Table, level: c_int) -> c_int {
            invoke(table, (*(*table).registration).guest.$name, (*table).guest.cast(),
                   [level as u32 as u64, 0, 0, 0])
        }
    )+};
}
checkpoint!(savepoint, release, rollback_to);

unsafe extern "C" fn rename(table: *mut Table, name: *const c_char) -> c_int {
    invoke(
        table,
        (*(*table).registration).guest.rename,
        (*table).guest.cast(),
        [name as u64, 0, 0, 0],
    )
}

unsafe extern "C" fn integrity(
    table: *mut Table,
    schema: *const c_char,
    name: *const c_char,
    flags: c_int,
    error: *mut *mut c_char,
) -> c_int {
    let mut message = null_mut();
    let rc = invoke(
        table,
        (*(*table).registration).guest.integrity,
        (*table).guest.cast(),
        [
            schema as u64,
            name as u64,
            flags as u32 as u64,
            addr_of_mut!(message) as u64,
        ],
    );
    return_message(error, message, rc)
}

unsafe extern "C" fn find_function(
    table: *mut Table,
    argc: c_int,
    name: *const c_char,
    out: *mut Option<Scalar>,
    argument: *mut *mut c_void,
) -> c_int {
    let mut callback = 0usize;
    let mut aux = 0usize;
    let rc = invoke(
        table,
        (*(*table).registration).guest.find_function,
        (*table).guest.cast(),
        [
            argc as u32 as u64,
            name as u64,
            addr_of_mut!(callback) as u64,
            addr_of_mut!(aux) as u64,
        ],
    );
    if rc == 0 || !callable(callback) {
        return 0;
    }
    // Prepared statements can retain the overload. SQLite pins this table
    // until their release, so keep one stable context per distinct pair.
    let context = (*table)
        .functions
        .entry((callback, aux))
        .or_insert_with(|| {
            Arc::new(GuestFuncCtx {
                x_func: callback,
                x_step: 0,
                x_final: 0,
                x_value: 0,
                x_inverse: 0,
                x_destroy: 0,
                guest_arg: aux,
            })
        });
    argument.write(Arc::as_ptr(context).cast_mut().cast());
    out.write(Some(overload));
    rc
}

unsafe extern "C" fn overload(ctx: *mut c_void, argc: c_int, argv: *mut *mut c_void) {
    during_callback(sqlite3_context_db_handle(ctx), || {
        func_scalar_trampoline(ctx, argc, argv)
    });
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Constraint {
    column: c_int,
    op: u8,
    usable: u8,
    term: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct OrderBy {
    column: c_int,
    descending: u8,
}

#[repr(C)]
struct Usage {
    argument: c_int,
    omit: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct IndexInfo {
    count: c_int,
    constraints: *mut Constraint,
    order_count: c_int,
    ordering: *mut OrderBy,
    usage: *mut Usage,
    number: c_int,
    text: *mut c_char,
    free_text: c_int,
    ordered: c_int,
    cost: f64,
    rows: i64,
    flags: c_int,
    used: u64,
}

const _: () = {
    assert!(size_of::<Constraint>() == 12);
    assert!(size_of::<OrderBy>() == 8);
    assert!(size_of::<Usage>() == 8);
    assert!(size_of::<IndexInfo>() == 96);
    assert!(offset_of!(IndexInfo, usage) == 32);
    assert!(offset_of!(IndexInfo, text) == 48);
    assert!(offset_of!(IndexInfo, cost) == 64);
    assert!(offset_of!(IndexInfo, used) == 88);
};

unsafe extern "C" fn best_index(table: *mut Table, native: *mut IndexInfo) -> c_int {
    // SQLite appends private planner state to sqlite3_index_info. Expose
    // only the public prefix and isolated input arrays. aConstraintUsage
    // is the caller-provided output array and is written in place.
    let mut info = native.read();
    let mut constraints = Vec::new();
    if info.count > 0 {
        constraints.extend_from_slice(std::slice::from_raw_parts(
            info.constraints,
            info.count as usize,
        ));
        info.constraints = constraints.as_mut_ptr();
    }
    let mut ordering = Vec::new();
    if info.order_count > 0 {
        ordering.extend_from_slice(std::slice::from_raw_parts(
            info.ordering,
            info.order_count as usize,
        ));
        info.ordering = ordering.as_mut_ptr();
    }
    let guest = addr_of_mut!(info).cast::<c_void>();
    let rc = during(Invocation::Plan { guest, native }, || {
        invoke(
            table,
            (*(*table).registration).guest.best_index,
            (*table).guest.cast(),
            [guest as u64, 0, 0, 0],
        )
    });
    if !info.text.is_null() {
        // SQLite can retain an unowned static string. A string marked for
        // sqlite3_free must instead transfer a distinct live allocation.
        if info.text == (*table).header.error {
            return SQLITE_MISUSE;
        }
        if info.free_text != 0 {
            if let Err(code) = allocations::take_string(info.text) {
                return code;
            }
        } else if !readable_sqlite_text(info.text) {
            return SQLITE_MISUSE;
        }
    }
    (*native).number = info.number;
    (*native).text = info.text;
    (*native).free_text = info.free_text;
    (*native).ordered = info.ordered;
    (*native).cost = info.cost;
    (*native).rows = info.rows;
    (*native).flags = info.flags;
    rc
}

// The planner helpers must receive the exact original SQLite allocation.
// Reject saved or fabricated guest pointers before consulting native state.
pub(super) unsafe fn planner(info: *mut c_void, constraint: Option<c_int>) -> Option<*mut c_void> {
    match ACTIVE.get() {
        Invocation::Plan { guest, native }
            if guest == info && constraint.is_none_or(|i| (0..(*native).count).contains(&i)) =>
        {
            Some(native.cast())
        }
        _ => None,
    }
}

pub(super) unsafe fn output(
    out: *mut *mut c_void,
    action: impl FnOnce(*mut *mut c_void) -> c_int,
) -> c_int {
    if out.is_null() || inaccessible(out as usize, size_of::<usize>(), true).is_some() {
        return SQLITE_MISUSE;
    }
    let mut value = null_mut();
    let rc = action(&mut value);
    out.write_unaligned(value);
    rc
}

type Iterate = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> c_int;

pub(super) unsafe fn iterate(
    value: *mut c_void,
    out: *mut *mut c_void,
    function: Option<Iterate>,
) -> c_int {
    output(out, |aligned| {
        if value.is_null() {
            return SQLITE_MISUSE;
        }
        let Invocation::Filter { argv, count } = ACTIVE.get() else {
            return SQLITE_ERROR;
        };
        if count == 0 || !std::slice::from_raw_parts(argv, count).contains(&value) {
            return SQLITE_ERROR;
        }
        function.map_or(SQLITE_ERROR, |f| f(value, aligned))
    })
}

#[cfg(test)]
mod tests;
