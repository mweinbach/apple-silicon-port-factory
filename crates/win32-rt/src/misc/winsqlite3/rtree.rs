// Wine 12.0-rc2 dlls/winsqlite3/winsqlite3.spec (Wine project authors,
// LGPL-2.1-or-later), include/winsqlite/winsqlite3.h and
// libs/sqlite3/sqlite3.c (SQLite 3.54.1, public domain).
//!
//! Use SQLite's scored query API for both MATCH forms. It provides a
//! registration destructor, which the legacy geometry API lacks. Legacy
//! geometry returns a boolean intersection and a zero search score.

use super::*;
use std::mem::offset_of;
use std::ptr::addr_of_mut;

type Destroy = unsafe extern "C" fn(*mut c_void);

#[repr(C)]
#[derive(Default)]
struct QueryInfo<D> {
    // sqlite3_rtree_geometry prefix
    context: *mut c_void,
    parameter_count: c_int,
    parameters: *mut f64,
    user: *mut c_void,
    delete_user: D,
    // sqlite3_rtree_query_info suffix
    coordinates: *mut f64,
    queue: *mut u32,
    coordinate_count: c_int,
    level: c_int,
    max_level: c_int,
    rowid: i64,
    parent_score: f64,
    parent_within: c_int,
    within: c_int,
    score: f64,
    sql_parameters: *mut *mut c_void,
}

type GuestInfo = QueryInfo<usize>;
type NativeInfo = QueryInfo<Option<Destroy>>;

const _: () = {
    assert!(size_of::<GuestInfo>() == 112);
    assert!(size_of::<NativeInfo>() == 112);
    assert!(offset_of!(GuestInfo, coordinates) == 40);
    assert!(offset_of!(GuestInfo, rowid) == 72);
    assert!(offset_of!(GuestInfo, within) == 92);
    assert!(offset_of!(GuestInfo, score) == 96);
};

#[derive(Clone, Copy)]
struct Registration {
    db: *mut c_void,
    callback: usize,
    context: *mut c_void,
    destructor: usize,
    geometry: bool,
}

unsafe extern "C" fn release_registration(raw: *mut c_void) {
    let entry = Box::from_raw(raw.cast::<Registration>());
    if entry.destructor != 0 {
        vtab::during_callback(entry.db, || {
            crate::call_guest8(entry.destructor, entry.context as u64, 0, 0, 0, 0, 0, 0, 0);
        });
    }
}

// SQLite invokes one cleanup per MATCH expression. Keep the same guest
// structure and its pUser/xDelUser through the entire scan. The guest can
// never overwrite SQLite's native callback, release hook or parameter list.
#[derive(Default)]
struct Scan {
    db: *mut c_void,
    guest: GuestInfo,
    parameters: Vec<f64>,
    sql_parameters: Vec<*mut c_void>,
    coordinates: Vec<f64>,
    queue: Vec<u32>,
}

impl Scan {
    unsafe fn new(native: &mut NativeInfo, entry: Registration) -> *mut Self {
        let mut scan = Box::<Self>::default();
        scan.db = entry.db;
        scan.guest.context = entry.context;
        scan.guest.parameter_count = native.parameter_count;
        if native.parameter_count > 0 {
            let count = native.parameter_count as usize;
            scan.parameters = std::slice::from_raw_parts(native.parameters, count).to_vec();
            scan.sql_parameters = std::slice::from_raw_parts(native.sql_parameters, count).to_vec();
            scan.guest.parameters = scan.parameters.as_mut_ptr();
            scan.guest.sql_parameters = scan.sql_parameters.as_mut_ptr();
        }
        scan.guest.coordinate_count = native.coordinate_count;
        scan.guest.max_level = native.max_level;
        scan.coordinates
            .resize(native.coordinate_count as usize, 0.0);
        scan.queue.resize(native.max_level as usize + 1, 0);
        scan.guest.coordinates = scan.coordinates.as_mut_ptr();
        scan.guest.queue = scan.queue.as_mut_ptr();
        let raw = Box::into_raw(scan);
        native.user = raw.cast();
        native.delete_user = Some(release_scan);
        raw
    }

    unsafe fn visit(&mut self, native: &NativeInfo) {
        self.coordinates.copy_from_slice(std::slice::from_raw_parts(
            native.coordinates,
            native.coordinate_count as usize,
        ));
        self.queue.copy_from_slice(std::slice::from_raw_parts(
            native.queue,
            native.max_level as usize + 1,
        ));
        self.guest.level = native.level;
        self.guest.rowid = native.rowid;
        self.guest.parent_score = native.parent_score;
        self.guest.parent_within = native.parent_within;
        self.guest.score = native.score;
        self.guest.within = native.within;
    }
}

unsafe extern "C" fn release_scan(raw: *mut c_void) {
    let scan = Box::from_raw(raw.cast::<Scan>());
    if callable(scan.guest.delete_user) {
        vtab::during_callback(scan.db, || {
            crate::call_guest8(
                scan.guest.delete_user,
                scan.guest.user as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
            );
        });
    }
}

unsafe extern "C" fn visit(native: *mut NativeInfo) -> c_int {
    let entry = *(*native).context.cast::<Registration>();
    vtab::during_callback(entry.db, || visit_guest(native, entry))
}

unsafe fn visit_guest(native: *mut NativeInfo, entry: Registration) -> c_int {
    let scan = if (*native).user.is_null() {
        Scan::new(&mut *native, entry)
    } else {
        (*native).user.cast::<Scan>()
    };
    (*scan).visit(&*native);
    let guest = addr_of_mut!((*scan).guest);
    let previous = (*guest).delete_user;
    let rc = if entry.geometry {
        let mut hit = 0i32;
        let rc = crate::call_guest8(
            entry.callback,
            guest as u64,
            (*guest).coordinate_count as u64,
            (*guest).coordinates as u64,
            addr_of_mut!(hit) as u64,
            0,
            0,
            0,
            0,
        );
        (*native).within = if hit == 0 { 0 } else { 2 };
        (*native).score = 0.0;
        rc
    } else {
        let rc = crate::call_guest8(entry.callback, guest as u64, 0, 0, 0, 0, 0, 0, 0);
        (*native).within = (*guest).within;
        (*native).score = (*guest).score;
        rc
    };
    let delete = (*guest).delete_user;
    if delete != previous && delete != 0 && !callable(delete) {
        (*guest).delete_user = 0;
        return SQLITE_MISUSE;
    }
    rc as c_int
}

pub(super) unsafe fn register(
    db: *mut c_void,
    name: *const c_char,
    callback: usize,
    context: *mut c_void,
    destructor: usize,
    geometry: bool,
) -> c_int {
    let connection = connections().registration(db);
    if destructor != 0 && !callable(destructor) {
        return SQLITE_MISUSE;
    }
    let fail = |rc| {
        if destructor != 0 {
            crate::call_guest8(destructor, context as u64, 0, 0, 0, 0, 0, 0, 0);
        }
        rc
    };
    let _connection = match connection {
        Ok(pin) => pin,
        Err(rc) => return fail(rc),
    };
    if !readable_sqlite_text(name) || !callable(callback) {
        return fail(SQLITE_MISUSE);
    }
    // WinSQLite's R*Tree coordinate and score fields are doubles.
    if sqlite3_compileoption_used(c"RTREE_INT_ONLY".as_ptr()) != 0 {
        return fail(SQLITE_ERROR);
    }
    let Some(set) = sql_sym!(
        "sqlite3_rtree_query_callback",
        unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            unsafe extern "C" fn(*mut NativeInfo) -> c_int,
            *mut c_void,
            Destroy,
        ) -> c_int
    ) else {
        return fail(SQLITE_ERROR);
    };
    let raw = Box::into_raw(Box::new(Registration {
        db,
        callback,
        context,
        destructor,
        geometry,
    }));
    // SQLite owns the registration even if create_function_v2 rejects
    // the name, runs out of memory or returns BUSY on replacement.
    set(db, name, visit, raw.cast(), release_registration)
}

#[cfg(test)]
mod tests;
