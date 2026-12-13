//! The opaque handle used by the rest of this DLL is the native sqlite3*.
//! Track its ownership at the three open calls so registering a module never
//! requires probing an arbitrary guest address with an SQLite API.
//!
//! See Wine 12.0-rc2 include/winsqlite/winsqlite3.h and libs/sqlite3/sqlite3.c
//! (SQLite 3.54.1, public domain) for sick handles, SQLITE_BUSY and close_v2.

use super::*;

struct Connection {
    // The map owns one strong reference. Each operation that may register a
    // guest callback retains another until the native call has returned.
    identity: Arc<()>,
    usable: bool,
    closing: bool,
    failure: Option<Box<extensions::OpenFailure>>,
    vfs: Option<Arc<vfs::Bridge>>,
    extended: bool,
}

#[derive(Default)]
pub(super) struct Connections(Mutex<HashMap<usize, Connection>>);

pub(super) fn connections() -> &'static Connections {
    static OPEN: OnceLock<Connections> = OnceLock::new();
    OPEN.get_or_init(Connections::default)
}

impl Connections {
    pub(super) fn opened(&self, db: *mut c_void, rc: c_int) {
        if db.is_null() {
            return;
        }
        // Even an error may return a "sick" database that must be closed.
        self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(
            db as usize,
            Connection {
                identity: Arc::new(()),
                usable: rc == SQLITE_OK,
                closing: false,
                failure: None,
                vfs: None,
                extended: false,
            },
        );
    }

    pub(super) fn attach_vfs(&self, db: *mut c_void, vfs: Arc<vfs::Bridge>) {
        if let Some(entry) = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&(db as usize))
        {
            entry.vfs = Some(vfs);
        }
    }

    pub(super) fn vfs(&self, db: *mut c_void) -> Option<Arc<vfs::Bridge>> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(db as usize))?
            .vfs
            .clone()
    }

    pub(super) fn failed_extension(
        &self,
        db: *mut c_void,
        failure: extensions::OpenFailure,
        extended: bool,
    ) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&(db as usize)) {
            entry.usable = false;
            entry.failure = Some(Box::new(failure));
            entry.extended = extended;
        }
    }

    pub(super) fn error<T>(
        &self,
        db: *mut c_void,
        read: impl FnOnce(&extensions::OpenFailure, bool) -> T,
    ) -> Option<T> {
        let map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get(&(db as usize))?;
        Some(read(entry.failure.as_ref()?, entry.extended))
    }

    pub(super) fn registration(&self, db: *mut c_void) -> Result<Arc<()>, c_int> {
        let map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get(&(db as usize)).ok_or(SQLITE_MISUSE)?;
        if entry.closing {
            return Err(SQLITE_BUSY);
        }
        if !entry.usable {
            return Err(SQLITE_MISUSE);
        }
        Ok(Arc::clone(&entry.identity))
    }

    pub(super) fn close(&self, db: *mut c_void, native: impl FnOnce() -> c_int) -> c_int {
        if db.is_null() {
            return SQLITE_OK;
        }
        let key = db as usize;
        let identity = {
            let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = map.get_mut(&key) else {
                return SQLITE_MISUSE;
            };
            if entry.closing || Arc::strong_count(&entry.identity) != 1 {
                return SQLITE_BUSY;
            }
            entry.closing = true;
            Arc::clone(&entry.identity)
        };

        // Native close can run guest destructors. Never hold our lock across
        // the call, and never wait for an in-progress registration to finish.
        let rc = native();
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(&key) {
            // SQLite can release the address before returning. An open on
            // another thread can already have published its new identity.
            if Arc::ptr_eq(&entry.identity, &identity) {
                if rc == SQLITE_OK {
                    // close_v2 zombies cannot accept registrations even if
                    // statements keep the native allocation alive.
                    map.remove(&key);
                } else {
                    entry.closing = false;
                }
            }
        }
        drop(identity);
        rc
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::ptr::{null, null_mut};

    unsafe extern "win64" fn released(raw: *const Cell<usize>) {
        (*raw).set((*raw).get() + 1);
    }

    unsafe extern "win64" fn query(_info: *mut c_void) -> c_int {
        SQLITE_ERROR
    }

    unsafe extern "win64" fn geometry(
        _info: *mut c_void,
        _n: c_int,
        _coordinates: *const f64,
        _hit: *mut c_int,
    ) -> c_int {
        SQLITE_ERROR
    }

    fn callback(f: *const ()) -> usize {
        crate::register_native_va(f as u64, f as usize);
        f as usize
    }

    unsafe fn rejects_registration(db: *mut c_void) {
        let name = c"handle_test".as_ptr();
        let released_count = Cell::new(0usize);
        let context = std::ptr::from_ref(&released_count).cast_mut().cast();
        let release = callback(released as *const ());
        assert_eq!(connections().registration(db).err(), Some(SQLITE_MISUSE));
        assert_eq!(
            sqlite3_create_module(db, name, null(), null_mut()),
            SQLITE_MISUSE
        );
        assert_eq!(
            sqlite3_create_module_v2(db, name, null(), context, release),
            SQLITE_MISUSE
        );
        assert_eq!(sqlite3_drop_modules(db, null()), SQLITE_MISUSE);
        assert_eq!(
            sqlite3_rtree_geometry_callback(db, name, callback(geometry as *const ()), context),
            SQLITE_MISUSE
        );
        assert_eq!(
            sqlite3_rtree_query_callback(db, name, callback(query as *const ()), context, release),
            SQLITE_MISUSE
        );
        assert_eq!(released_count.get(), 2);
    }

    #[test]
    fn sqlite3_registration_rejects_readable_non_databases_and_stale_handles() {
        unsafe {
            let mut buffer = [0usize; 4];
            let fake = buffer.as_mut_ptr().cast();
            // The previous single-word mapping check accepted this buffer.
            assert!(mapped_sqlite_handle(fake));
            rejects_registration(fake);
            assert_eq!(buffer, [0usize; 4]);
            let mut db = null_mut();
            assert_eq!(sqlite3_open(c":memory:".as_ptr(), &mut db), SQLITE_OK);
            assert_eq!(sqlite3_close(db), SQLITE_OK);
            rejects_registration(db);
            assert_eq!(sqlite3_close_v2(db), SQLITE_MISUSE);
            assert_eq!(sqlite3_close(null_mut()), SQLITE_OK);
            assert_eq!(sqlite3_close_v2(null_mut()), SQLITE_OK);
        }
    }

    #[test]
    fn sqlite3_registration_open16_open_v2_and_failed_open() {
        unsafe {
            let mut db = null_mut();
            let wide = to_wide_z(":memory:");
            let flags = SQLITE_OPEN_CREATE | SQLITE_OPEN_READWRITE;
            assert_eq!(sqlite3_open16(wide.as_ptr().cast(), &mut db), SQLITE_OK);
            let name = c"handle_test".as_ptr();
            assert_eq!(
                sqlite3_create_module(db, name, null(), null_mut()),
                SQLITE_OK
            );
            assert_eq!(sqlite3_close_v2(db), SQLITE_OK);
            assert_eq!(
                sqlite3_open_v2(c":memory:".as_ptr(), &mut db, flags, null()),
                SQLITE_OK
            );
            assert_eq!(
                sqlite3_create_module(db, name, null(), null_mut()),
                SQLITE_OK
            );
            assert_eq!(sqlite3_close(db), SQLITE_OK);
            assert_ne!(
                sqlite3_open_v2(
                    c":memory:".as_ptr(),
                    &mut db,
                    flags,
                    c"no-such-vfs-for-test".as_ptr()
                ),
                SQLITE_OK
            );
            assert!(!db.is_null());
            rejects_registration(db);
            assert_ne!(sqlite3_errcode(db), SQLITE_OK);
            assert_eq!(sqlite3_close(db), SQLITE_OK);
        }
    }

    #[test]
    fn sqlite3_registration_excludes_close_and_rejects_deferred_close() {
        unsafe {
            let mut db = null_mut();
            assert_eq!(sqlite3_open(c":memory:".as_ptr(), &mut db), SQLITE_OK);
            let identity = connections().registration(db).unwrap();
            let key = db as usize;
            let result = std::thread::spawn(move || {
                let db = key as *mut c_void;
                (sqlite3_close(db), sqlite3_close_v2(db))
            });
            assert_eq!(result.join().unwrap(), (SQLITE_BUSY, SQLITE_BUSY));
            drop(identity);
            let mut stmt = null_mut();
            assert_eq!(
                sqlite3_prepare_v2(db, c"SELECT 7".as_ptr(), -1, &mut stmt, null_mut()),
                SQLITE_OK
            );
            assert_eq!(sqlite3_close(db), SQLITE_BUSY);
            assert_eq!(
                sqlite3_create_module(db, c"still_open".as_ptr(), null(), null_mut()),
                SQLITE_OK
            );
            assert_eq!(sqlite3_close_v2(db), SQLITE_OK);
            rejects_registration(db);
            assert_eq!(sqlite3_step(stmt), SQLITE_ROW);
            assert_eq!(sqlite3_column_int(stmt, 0), 7);
            assert_eq!(sqlite3_finalize(stmt), SQLITE_OK);
            rejects_registration(db);
        }
    }

    #[test]
    fn sqlite3_close_completion_cannot_retire_a_reused_address() {
        // Model address reuse deterministically, without depending on the
        // system allocator's choice of address or dereferencing a freed DB.
        let local = Connections::default();
        let mut token = 0usize;
        let db = std::ptr::from_mut(&mut token).cast();
        local.opened(db, SQLITE_OK);
        let key = db as usize;
        let rc = local.close(db, || {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let db = key as *mut c_void;
                    assert_eq!(local.registration(db).err(), Some(SQLITE_BUSY));
                    assert_eq!(local.close(db, || unreachable!()), SQLITE_BUSY);
                    local.opened(db, SQLITE_OK);
                    assert!(local.registration(db).is_ok());
                });
            });
            SQLITE_OK
        });
        assert_eq!(rc, SQLITE_OK);
        assert!(local.registration(db).is_ok());
        assert_eq!(local.close(db, || SQLITE_OK), SQLITE_OK);
        assert_eq!(local.registration(db).err(), Some(SQLITE_MISUSE));
        assert_eq!(local.close(db, || unreachable!()), SQLITE_MISUSE);
    }
}
