//! Retail `winsqlite3.dll` compatibility data export `sqlite3_unsupported_selecttrace`.
//!
//! Corroborated against retail x64 `winsqlite3.dll` builds and CodeView PDBs:
//! - `3.29.0` (`5D262F2Bdb000`): absent.
//! - `3.34.1` (`6008ACA9e4000`, ord 229, `.data` BSS RVA `0xd9314`, 4-byte aligned,
//!   `sqlite3.lo`, 0 `.text` xrefs): upstream SQLite 3.33–3.34 renamed its debug-only
//!   `sqlite3SelectTrace` flag to `sqlite3_unsupported_selecttrace`.
//! - `3.43.2` (`E71EA27E104000`, ord 236, `.data` BSS RVA `0xf90c8`, `sz=0x4`,
//!   `legacy_compat.obj`, 0 `.text` xrefs), `3.51.1` (all 5 retail builds, ord 241,
//!   `.data` BSS, 0 `.text` xrefs), and `3.53.4` (`6AC8DAB110b000`, SHA-256
//!   `d3cd501d97ef92d1c46704b774939b2177385aaea600d2d73d1323654bf7689f`, ord 243,
//!   `.data` BSS RVA `0x1015f8..0x1015fc`, `sz=0x4`, `chars=0xc0303080`,
//!   `legacy_compat.obj` alongside `sqlite3_fts3_may_be_corrupt`, 0 `.text` xrefs,
//!   0 abs VA refs): retail Windows keeps it strictly as a zero-initialized 4-byte
//!   RW `.data` BSS global export for ABI compatibility, without `SQLITE_DEBUG` or
//!   `SQLITE_ENABLE_SELECTTRACE`.
//!
//! Host `/usr/lib/libsqlite3.dylib` (`3.54.0`) is likewise built without `SQLITE_DEBUG`
//! or `SQLITE_ENABLE_SELECTTRACE` and does not export `sqlite3_selecttrace` or
//! `sqlite3_unsupported_selecttrace`. Exposing the 4-byte RW `.data` cell via
//! `EXTRA_EXPORTS` matches retail Windows x64 ABI with zero fake tracing and zero
//! host SQLite mutations.

use std::sync::atomic::AtomicU32;

/// 4-byte RW `.data` BSS export matching retail `winsqlite3.dll!sqlite3_unsupported_selecttrace`.
pub(super) static SQLITE3_UNSUPPORTED_SELECTTRACE: AtomicU32 = AtomicU32::new(0);

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{c_char, c_void};
    use std::ptr::{null, null_mut};
    use std::sync::{Mutex, OnceLock};
    use std::sync::atomic::Ordering;

    fn test_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    struct RestoreSelectTrace(u32);

    impl RestoreSelectTrace {
        fn capture() -> Self {
            Self(SQLITE3_UNSUPPORTED_SELECTTRACE.load(Ordering::Acquire))
        }
    }

    impl Drop for RestoreSelectTrace {
        fn drop(&mut self) {
            SQLITE3_UNSUPPORTED_SELECTTRACE.store(self.0, Ordering::Release);
        }
    }

    #[test]
    fn sqlite3_unsupported_selecttrace_data_export_identity_and_rw_persistence() {
        let _guard = test_lock().lock().unwrap_or_else(|e| e.into_inner());
        let _restore = RestoreSelectTrace::capture();

        assert_eq!(std::mem::size_of::<AtomicU32>(), 4);
        assert_eq!(std::mem::align_of::<AtomicU32>(), 4);

        let ptr = crate::lookup("winsqlite3.dll", "sqlite3_unsupported_selecttrace")
            .expect("winsqlite3.dll!sqlite3_unsupported_selecttrace export");
        let expected = std::ptr::addr_of!(SQLITE3_UNSUPPORTED_SELECTTRACE).cast::<()>();
        assert_eq!(ptr, expected);
        assert_eq!((ptr as usize) % 4, 0);

        // Data export must reside in writable non-text storage, distinct from sibling
        // data and code exports.
        assert!(!crate::is_unregistered_host_text(ptr as usize));
        assert!(crate::kernel32::memory::inaccessible(ptr as usize, 4, true).is_none());
        for sibling in [
            "sqlite3_fts3_may_be_corrupt",
            "sqlite3_data_directory",
            "sqlite3_temp_directory",
            "sqlite3_version",
            "sqlite3_open",
            "sqlite3_trace_v2",
        ] {
            let other = crate::lookup("winsqlite3.dll", sibling).expect(sibling);
            assert_ne!(ptr, other, "must not alias {sibling}");
        }

        // Negative symbol lookups must not falsely resolve.
        assert!(crate::lookup("winsqlite3.dll", "sqlite3_selecttrace").is_none());
        assert!(crate::lookup("winsqlite3.dll", "SQLITE3_UNSUPPORTED_SELECTTRACE").is_none());

        // Zero-initialized BSS state and guest-local RW persistence, including safe
        // unaligned byte-offset staging.
        assert_eq!(SQLITE3_UNSUPPORTED_SELECTTRACE.load(Ordering::Acquire), 0);
        let cell = ptr as *mut u32;
        let fts3_ptr = crate::lookup("winsqlite3.dll", "sqlite3_fts3_may_be_corrupt")
            .expect("sqlite3_fts3_may_be_corrupt") as *const u32;
        unsafe {
            let fts3_before = std::ptr::read_unaligned(fts3_ptr);
            assert_eq!(std::ptr::read_unaligned(cell), 0);

            let mut unaligned = [0xAAu8; 6];
            let staged_in = unaligned.as_mut_ptr().add(1).cast::<u32>();
            std::ptr::write_unaligned(staged_in, 0x1234_5678u32);
            std::ptr::write_unaligned(cell, std::ptr::read_unaligned(staged_in));

            assert_eq!(
                SQLITE3_UNSUPPORTED_SELECTTRACE.load(Ordering::Acquire),
                0x1234_5678u32
            );
            let raw = std::slice::from_raw_parts(ptr.cast::<u8>(), 4);
            assert_eq!(raw, &[0x78, 0x56, 0x34, 0x12]);

            let mut out_buf = [0x55u8; 6];
            let staged_out = out_buf.as_mut_ptr().add(1).cast::<u32>();
            std::ptr::write_unaligned(staged_out, std::ptr::read_unaligned(cell));
            assert_eq!(std::ptr::read_unaligned(staged_out), 0x1234_5678u32);
            assert_eq!((out_buf[0], out_buf[5]), (0x55, 0x55));

            std::ptr::write_unaligned(cell, 0x0000_0fffu32);
            assert_eq!(std::ptr::read_unaligned(cell), 0x0000_0fffu32);
            assert_eq!(std::ptr::read_unaligned(fts3_ptr), fts3_before);
        }
    }

    #[test]
    fn sqlite3_unsupported_selecttrace_preserves_host_queries_without_fake_tracing() {
        let _guard = test_lock().lock().unwrap_or_else(|e| e.into_inner());
        let _restore = RestoreSelectTrace::capture();

        unsafe {
            // Neither retail winsqlite3.dll nor host libsqlite3 enables selecttrace/debug.
            assert_eq!(super::super::sqlite3_compileoption_used(null()), 0);
            for opt in [
                c"ENABLE_SELECTTRACE",
                c"SQLITE_ENABLE_SELECTTRACE",
                c"DEBUG",
                c"SQLITE_DEBUG",
            ] {
                assert_eq!(
                    super::super::sqlite3_compileoption_used(opt.as_ptr()),
                    0,
                    "unexpected debug/selecttrace option: {:?}",
                    opt
                );
            }

            SQLITE3_UNSUPPORTED_SELECTTRACE.store(0xffff_ffffu32, Ordering::Release);

            let mut db: *mut c_void = null_mut();
            assert_eq!(
                super::super::sqlite3_open(c":memory:".as_ptr(), &mut db),
                super::super::SQLITE_OK
            );
            assert!(!db.is_null());

            let setup = c"CREATE TABLE t(x INTEGER); INSERT INTO t VALUES (7), (35);";
            assert_eq!(
                super::super::sqlite3_exec(db, setup.as_ptr(), 0, null_mut(), null_mut()),
                super::super::SQLITE_OK
            );

            let mut stmt: *mut c_void = null_mut();
            let mut tail: *const c_char = null();
            let query = c"SELECT SUM(x) FROM t;";
            assert_eq!(
                super::super::sqlite3_prepare_v2(db, query.as_ptr(), -1, &mut stmt, &mut tail),
                super::super::SQLITE_OK
            );
            assert!(!stmt.is_null());
            assert_eq!(super::super::sqlite3_step(stmt), super::super::SQLITE_ROW);
            assert_eq!(super::super::sqlite3_column_int(stmt, 0), 42);
            assert_eq!(super::super::sqlite3_step(stmt), super::super::SQLITE_DONE);
            assert_eq!(super::super::sqlite3_finalize(stmt), super::super::SQLITE_OK);
            assert_eq!(super::super::sqlite3_errcode(db), super::super::SQLITE_OK);
            assert_eq!(super::super::sqlite3_close(db), super::super::SQLITE_OK);

            // Live SQLite execution must not mutate the guest-local compat cell.
            assert_eq!(
                SQLITE3_UNSUPPORTED_SELECTTRACE.load(Ordering::Acquire),
                0xffff_ffffu32
            );
        }
    }
}
