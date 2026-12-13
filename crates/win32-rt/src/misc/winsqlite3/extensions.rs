//! Guest static SQLite extensions. The system SQLite library belongs to the
//! entire process and may disable host extensions. Guest callbacks stay
//! local to the three winsqlite3 open calls. See the public-domain SQLite
//! 3.54.1 amalgamation in Wine 12.0-rc2 libs/sqlite3/sqlite3.c, loadext.c
//! (sqlite3AutoLoadExtensions, sqlite3_api_routines and sqlite3Apis).
//! Dynamic library loading remains disabled.

use super::*;
use crate::kernel32::memory::inaccessible;
use std::ptr::{addr_of_mut, null_mut};

// Win64 function-pointer slots in sqlite3_api_routines order. The entry at
// 63 is retired, conditional features match the pinned SQLite build, and
// absent DLL functions are NULL. Names resolve to our Win64 bridges only.
#[rustfmt::skip]
const API: [&str; 279] = [
    /*   0 */ "aggregate_context", "aggregate_count", "bind_blob", "bind_double", "bind_int",
    /*   5 */ "bind_int64", "bind_null", "bind_parameter_count", "bind_parameter_index", "bind_parameter_name",
    /*  10 */ "bind_text", "bind_text16", "bind_value", "busy_handler", "busy_timeout",
    /*  15 */ "changes", "close", "collation_needed", "collation_needed16", "column_blob",
    /*  20 */ "column_bytes", "column_bytes16", "column_count", "column_database_name", "column_database_name16",
    /*  25 */ "column_decltype", "column_decltype16", "column_double", "column_int", "column_int64",
    /*  30 */ "column_name", "column_name16", "column_origin_name", "column_origin_name16", "column_table_name",
    /*  35 */ "column_table_name16", "column_text", "column_text16", "column_type", "column_value",
    /*  40 */ "commit_hook", "complete", "complete16", "create_collation", "create_collation16",
    /*  45 */ "create_function", "create_function16", "create_module", "data_count", "db_handle",
    /*  50 */ "declare_vtab", "enable_shared_cache", "errcode", "errmsg", "errmsg16",
    /*  55 */ "exec", "expired", "finalize", "free", "free_table",
    /*  60 */ "get_autocommit", "get_auxdata", "get_table", "", "interrupt",
    /*  65 */ "last_insert_rowid", "libversion", "libversion_number", "malloc", "mprintf",
    /*  70 */ "open", "open16", "prepare", "prepare16", "profile",
    /*  75 */ "progress_handler", "realloc", "reset", "result_blob", "result_double",
    /*  80 */ "result_error", "result_error16", "result_int", "result_int64", "result_null",
    /*  85 */ "result_text", "result_text16", "result_text16be", "result_text16le", "result_value",
    /*  90 */ "rollback_hook", "set_authorizer", "set_auxdata", "snprintf", "step",
    /*  95 */ "table_column_metadata", "thread_cleanup", "total_changes", "trace", "transfer_bindings",
    /* 100 */ "update_hook", "user_data", "value_blob", "value_bytes", "value_bytes16",
    /* 105 */ "value_double", "value_int", "value_int64", "value_numeric_type", "value_text",
    /* 110 */ "value_text16", "value_text16be", "value_text16le", "value_type", "vmprintf",
    /* 115 */ "overload_function", "prepare_v2", "prepare16_v2", "clear_bindings", "create_module_v2",
    /* 120 */ "bind_zeroblob", "blob_bytes", "blob_close", "blob_open", "blob_read",
    /* 125 */ "blob_write", "create_collation_v2", "file_control", "memory_highwater", "memory_used",
    /* 130 */ "mutex_alloc", "mutex_enter", "mutex_free", "mutex_leave", "mutex_try",
    /* 135 */ "open_v2", "release_memory", "result_error_nomem", "result_error_toobig", "sleep",
    /* 140 */ "soft_heap_limit", "vfs_find", "vfs_register", "vfs_unregister", "threadsafe",
    /* 145 */ "result_zeroblob", "result_error_code", "test_control", "randomness", "context_db_handle",
    /* 150 */ "extended_result_codes", "limit", "next_stmt", "sql", "status",
    /* 155 */ "backup_finish", "backup_init", "backup_pagecount", "backup_remaining", "backup_step",
    /* 160 */ "compileoption_get", "compileoption_used", "create_function_v2", "db_config", "db_mutex",
    /* 165 */ "db_status", "extended_errcode", "log", "soft_heap_limit64", "sourceid",
    /* 170 */ "stmt_status", "strnicmp", "", "wal_autocheckpoint", "wal_checkpoint",
    /* 175 */ "wal_hook", "blob_reopen", "vtab_config", "vtab_on_conflict", "close_v2",
    /* 180 */ "db_filename", "db_readonly", "db_release_memory", "errstr", "stmt_busy",
    /* 185 */ "stmt_readonly", "stricmp", "uri_boolean", "uri_int64", "uri_parameter",
    /* 190 */ "vsnprintf", "wal_checkpoint_v2", "auto_extension", "bind_blob64", "bind_text64",
    /* 195 */ "cancel_auto_extension", "load_extension", "malloc64", "msize", "realloc64",
    /* 200 */ "reset_auto_extension", "result_blob64", "result_text64", "strglob", "value_dup",
    /* 205 */ "value_free", "result_zeroblob64", "bind_zeroblob64", "value_subtype", "result_subtype",
    /* 210 */ "status64", "strlike", "db_cacheflush", "system_errno", "trace_v2",
    /* 215 */ "expanded_sql", "set_last_insert_rowid", "prepare_v3", "prepare16_v3", "bind_pointer",
    /* 220 */ "result_pointer", "value_pointer", "vtab_nochange", "value_nochange", "vtab_collation",
    /* 225 */ "keyword_count", "keyword_name", "keyword_check", "str_new", "str_finish",
    /* 230 */ "str_appendf", "str_vappendf", "str_append", "str_appendall", "str_appendchar",
    /* 235 */ "str_reset", "str_errcode", "str_length", "str_value", "create_window_function",
    /* 240 */ "", "stmt_isexplain", "value_frombind", "drop_modules", "hard_heap_limit64",
    /* 245 */ "uri_key", "filename_database", "filename_journal", "filename_wal", "create_filename",
    /* 250 */ "free_filename", "database_file_object", "txn_state", "changes64", "total_changes64",
    /* 255 */ "autovacuum_pages", "error_offset", "vtab_rhs_value", "vtab_distinct", "vtab_in",
    /* 260 */ "vtab_in_first", "vtab_in_next", "deserialize", "serialize", "db_name",
    /* 265 */ "value_encoding", "is_interrupted", "stmt_explain", "get_clientdata", "set_clientdata",
    /* 270 */ "setlk_timeout", "set_errmsg", "db_status64", "str_truncate", "str_free",
    /* 275 */ "", "", "incomplete", "result_str",
];

fn api() -> &'static [usize; API.len()] {
    static TABLE: OnceLock<[usize; API.len()]> = OnceLock::new();
    TABLE.get_or_init(|| {
        API.map(|name| {
            if name.is_empty() {
                return 0;
            }
            let Some(entry) = crate::lookup("winsqlite3.dll", &format!("sqlite3_{name}")) else {
                return 0;
            };
            crate::register_native_va(entry as u64, entry as usize);
            entry as usize
        })
    })
}

// Keep registration order. Cancellation replaces the removed entry with
// the last, as sqlite3_cancel_auto_extension does. Re-read each index
// after a callback so self-cancel and reset take effect during the open.
static INITIALIZERS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

pub(super) unsafe fn register(entry: usize) -> c_int {
    if !callable(entry) {
        return SQLITE_MISUSE;
    }
    let rc = sqlite3_initialize();
    if rc != SQLITE_OK {
        return rc;
    }
    let mut entries = INITIALIZERS.lock().unwrap_or_else(|e| e.into_inner());
    if !entries.contains(&entry) {
        if entries.try_reserve(1).is_err() {
            return SQLITE_NOMEM;
        }
        entries.push(entry);
    }
    SQLITE_OK
}

pub(super) fn cancel(entry: usize) -> c_int {
    let mut entries = INITIALIZERS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(index) = entries.iter().position(|&x| x == entry) {
        entries.swap_remove(index);
        1
    } else {
        0
    }
}

pub(super) fn reset() {
    INITIALIZERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

pub(super) struct OpenFailure {
    pub code: c_int,
    pub message: CString,
    pub wide: Vec<u16>,
}

impl OpenFailure {
    fn new(code: c_int, reason: &str) -> Self {
        let text = format!("automatic extension loading failed: {reason}");
        Self {
            code,
            message: to_cstring_lossy(&text),
            wide: to_wide_z(&text),
        }
    }
}

unsafe fn run(db: *mut c_void) -> Result<(), OpenFailure> {
    let _lease = connections()
        .registration(db)
        .map_err(|code| OpenFailure::new(code, "invalid database handle"))?;
    for index in 0.. {
        let entry = INITIALIZERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(index)
            .copied();
        let Some(entry) = entry else { break };
        if !callable(entry) {
            return Err(OpenFailure::new(SQLITE_MISUSE, "invalid extension address"));
        }
        let mut message: *mut c_char = null_mut();
        // The lease blocks reentrant close but allows the extension to
        // install functions and virtual tables on this new connection.
        let rc = crate::call_guest8(
            entry,
            db as u64,
            addr_of_mut!(message) as u64,
            api().as_ptr() as u64,
            0,
            0,
            0,
            0,
            0,
        ) as c_int;
        let message = allocations::take_string(message)
            .map_err(|code| OpenFailure::new(code, "invalid extension error buffer"))?;
        let error = (rc != SQLITE_OK).then(|| {
            if message.is_null() {
                OpenFailure::new(rc, "")
            } else {
                OpenFailure::new(rc, &CStr::from_ptr(message).to_string_lossy())
            }
        });
        sqlite3_free(message.cast());
        if let Some(error) = error {
            return Err(error);
        }
    }
    Ok(())
}

pub(super) unsafe fn finish_open(
    mut db: *mut c_void,
    mut rc: c_int,
    flags: c_int,
    out: *mut *mut c_void,
    bridge: Option<Arc<vfs::Bridge>>,
) -> c_int {
    const SQLITE_OPEN_EXRESCODE: c_int = 0x0200_0000;
    connections().opened(db, rc);
    if let Some(bridge) = bridge {
        connections().attach_vfs(db, bridge);
    }
    if rc == SQLITE_OK && !db.is_null() {
        if let Err(error) = run(db) {
            rc = if flags & SQLITE_OPEN_EXRESCODE != 0 {
                error.code
            } else {
                error.code & 0xff
            };
            if rc & 0xff == SQLITE_NOMEM {
                sqlite3_close_v2(db);
                db = null_mut();
            } else {
                // Leave a closable error handle, just as openDatabase does.
                connections().failed_extension(db, error, flags & SQLITE_OPEN_EXRESCODE != 0);
            }
        }
    }
    if inaccessible(out as usize, size_of::<usize>(), true).is_some() {
        // A guest initializer can change the output mapping.
        sqlite3_close_v2(db);
        return SQLITE_MISUSE;
    }
    out.write_unaligned(db);
    rc
}

// Dispatch only operations with known signatures. Never forward a raw
// callback or a host-global fault injection request from guest varargs.
pub(super) unsafe fn test_control(op: c_int, a: usize, b: usize) -> c_int {
    const ASSERT: c_int = 12;
    const ALWAYS: c_int = 13;
    const OPTIMIZATIONS: c_int = 15;
    const GETOPT: c_int = 16;
    const BYTEORDER: c_int = 22;
    const ISINIT: c_int = 23;
    const SORTER_MMAP: c_int = 24;
    let Some(control) = sql_sym!(
        "sqlite3_test_control",
        unsafe extern "C" fn(c_int, ...) -> c_int
    ) else {
        return SQLITE_NOTFOUND;
    };
    match op {
        BYTEORDER | ISINIT => control(op),
        ASSERT if a as c_int == 1 => control(op, 1i32),
        ALWAYS => control(op, a as c_int),
        OPTIMIZATIONS | GETOPT | SORTER_MMAP => {
            let db = a as *mut c_void;
            let Ok(_lease) = connections().registration(db) else {
                return SQLITE_MISUSE;
            };
            if op == GETOPT {
                if b == 0 || inaccessible(b, size_of::<c_int>(), true).is_some() {
                    return SQLITE_MISUSE;
                }
                // GETOPT replaced the former ISKEYWORD opcode. Limit this
                // call to the 3.54 ABI verified against the amalgamation.
                if sqlite3_libversion_number() < 3_054_000 {
                    return SQLITE_NOTFOUND;
                }
                let mut bits = 0i32;
                let rc = control(op, db, &mut bits as *mut c_int);
                if rc == SQLITE_OK {
                    (b as *mut c_int).write_unaligned(bits);
                }
                rc
            } else if op == OPTIMIZATIONS {
                control(op, db, b as u32)
            } else {
                control(op, db, b as c_int)
            }
        }
        _ => SQLITE_MISUSE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;
    use std::sync::atomic::AtomicUsize;

    static CALLS: AtomicUsize = AtomicUsize::new(0);
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            reset();
        }
    }

    unsafe extern "win64" fn initialize(
        db: *mut c_void,
        message: *mut *mut c_char,
        routines: *const usize,
    ) -> c_int {
        if message.is_null()
            || !message.read_unaligned().is_null()
            || routines.is_null()
            || routines.add(63).read_unaligned() != 0
            || routines.add(67).read_unaligned() != sqlite3_libversion_number as *const () as usize
            || sqlite3_close(db) != SQLITE_BUSY
        {
            return SQLITE_ERROR;
        }
        CALLS.fetch_add(1, Ordering::Relaxed);
        sqlite3_exec(
            db,
            c"CREATE TABLE auto_table(i)".as_ptr(),
            0,
            null_mut(),
            null_mut(),
        )
    }

    unsafe extern "win64" fn failure(
        _: *mut c_void,
        message: *mut *mut c_char,
        _: *const usize,
    ) -> c_int {
        message.write_unaligned(alloc_sqlite_cstring("example rejection"));
        sqlite3_reset_auto_extension();
        0x113 // SQLITE_CONSTRAINT_CHECK
    }

    unsafe extern "win64" fn bad_error(
        _: *mut c_void,
        message: *mut *mut c_char,
        _: *const usize,
    ) -> c_int {
        message.write_unaligned(c"not allocated".as_ptr().cast_mut());
        SQLITE_ERROR
    }

    unsafe extern "win64" fn no_memory(
        _: *mut c_void,
        _: *mut *mut c_char,
        _: *const usize,
    ) -> c_int {
        SQLITE_NOMEM
    }

    fn callback(entry: *const ()) -> usize {
        crate::register_native_va(entry as u64, entry as usize);
        entry as usize
    }

    #[test]
    fn sqlite3_auto_extensions_use_guest_table_and_open_lifetime() {
        let _reset = Reset;
        unsafe {
            let name = c":memory:".as_ptr();
            let flags = SQLITE_OPEN_CREATE | SQLITE_OPEN_READWRITE;
            let mut db = null_mut();
            let entry = callback(initialize as *const ());
            let reject = callback(failure as *const ());
            reset();
            CALLS.store(0, Ordering::Relaxed);
            assert_eq!(sqlite3_auto_extension(0), SQLITE_MISUSE);
            assert_eq!(sqlite3_cancel_auto_extension(0), 0);
            assert_eq!(sqlite3_auto_extension(entry), SQLITE_OK);
            assert_eq!(sqlite3_auto_extension(entry), SQLITE_OK);
            assert_ne!(
                sqlite3_open_v2(name, &mut db, flags, c"absent-test-vfs".as_ptr()),
                SQLITE_OK
            );
            assert_eq!(sqlite3_close(db), SQLITE_OK);
            assert_eq!(CALLS.load(Ordering::Relaxed), 0);
            assert_eq!(sqlite3_open(name, &mut db), SQLITE_OK);
            assert_eq!(
                sqlite3_exec(
                    db,
                    c"INSERT INTO auto_table VALUES(7)".as_ptr(),
                    0,
                    null_mut(),
                    null_mut()
                ),
                SQLITE_OK
            );
            assert_eq!(sqlite3_close(db), SQLITE_OK);
            assert_eq!(CALLS.load(Ordering::Relaxed), 1);
            assert_eq!(sqlite3_cancel_auto_extension(entry), 1);
            assert_eq!(sqlite3_cancel_auto_extension(entry), 0);
            assert_eq!(sqlite3_auto_extension(reject), SQLITE_OK);
            assert_eq!(sqlite3_auto_extension(entry), SQLITE_OK);
            let wide = to_wide_z(":memory:");
            assert_eq!(
                sqlite3_open16(wide.as_ptr().cast(), &mut db),
                SQLITE_CONSTRAINT
            );
            assert!(!db.is_null());
            assert_eq!(sqlite3_errcode(db), SQLITE_CONSTRAINT);
            assert_eq!(sqlite3_extended_errcode(db), 0x113);
            assert_eq!(
                CStr::from_ptr(sqlite3_errmsg(db)),
                c"automatic extension loading failed: example rejection"
            );
            assert!(read_wide_z(sqlite3_errmsg16(db).cast(), 128).ends_with("example rejection"));
            let mut stmt = null_mut();
            assert_eq!(
                sqlite3_prepare_v2(db, c"SELECT 1".as_ptr(), -1, &mut stmt, null_mut()),
                SQLITE_MISUSE
            );
            assert!(stmt.is_null());
            assert_eq!(sqlite3_close_v2(db), SQLITE_OK);
            assert_eq!(sqlite3_cancel_auto_extension(reject), 0);
            assert_eq!(sqlite3_open_v2(name, &mut db, flags, null()), SQLITE_OK);
            assert_eq!(sqlite3_close(db), SQLITE_OK);
            assert_eq!(CALLS.load(Ordering::Relaxed), 1);
            assert_eq!(sqlite3_auto_extension(reject), SQLITE_OK);
            assert_eq!(
                sqlite3_open_v2(name, &mut db, flags | 0x0200_0000, null()),
                0x113
            );
            assert_eq!(sqlite3_errcode(db), 0x113);
            assert_eq!(sqlite3_close(db), SQLITE_OK);
            assert_eq!(
                sqlite3_auto_extension(callback(bad_error as *const ())),
                SQLITE_OK
            );
            assert_eq!(sqlite3_open(name, &mut db), SQLITE_MISUSE);
            assert_eq!(sqlite3_close(db), SQLITE_OK);
            sqlite3_reset_auto_extension();
            assert_eq!(
                sqlite3_auto_extension(callback(no_memory as *const ())),
                SQLITE_OK
            );
            assert_eq!(sqlite3_open(name, &mut db), SQLITE_NOMEM);
            assert!(db.is_null());
        }
    }

    #[test]
    fn sqlite3_test_control_stages_integer_results_and_declines_callback_operations() {
        unsafe {
            assert_eq!(sqlite3_global_recover(), SQLITE_OK);
            assert_eq!(
                sqlite3_memory_alarm(usize::MAX, null_mut(), i64::MAX),
                SQLITE_OK
            );
            assert_eq!(sqlite3_test_control(9, usize::MAX, 0), SQLITE_MISUSE);
            assert_eq!(sqlite3_test_control(16, 0, usize::MAX), SQLITE_MISUSE);
            let mut db = null_mut();
            assert_eq!(sqlite3_open(c":memory:".as_ptr(), &mut db), SQLITE_OK);
            assert_eq!(sqlite3_test_control(23, 0, 0), SQLITE_OK);
            assert!(matches!(sqlite3_test_control(22, 0, 0), 10 | 123410));
            if sqlite3_libversion_number() >= 3_054_000 {
                let mut bytes = [0x55u8; 6];
                let bits = bytes.as_mut_ptr().add(1).cast::<i32>();
                assert_eq!(sqlite3_test_control(15, db as usize, 0x842), SQLITE_OK);
                assert_eq!(
                    sqlite3_test_control(16, db as usize, bits as usize),
                    SQLITE_OK
                );
                assert_eq!(bits.read_unaligned(), 0x842);
                assert_eq!((bytes[0], bytes[5]), (0x55, 0x55));
            }
            assert_eq!(sqlite3_close(db), SQLITE_OK);
            assert_eq!(sqlite3_test_control(15, db as usize, 0), SQLITE_MISUSE);
        }
    }
}
