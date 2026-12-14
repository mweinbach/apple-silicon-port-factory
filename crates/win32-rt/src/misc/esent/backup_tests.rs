#[test]
fn backup_and_restore_round_trip_via_guest_vfs() {
    use std::ptr::{null, null_mut};
    let tmp = std::env::temp_dir().join(format!(
        "esent_backup_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    crate::path::add_mount("E:\\EsentBak", &tmp);

    unsafe {
        let mut inst: JET_INSTANCE = JET_instanceNil;
        assert_eq!(JetCreateInstanceA(&mut inst, b"BakSrc\0".as_ptr()), 0);
        assert_eq!(JetInit(&mut inst), 0);
        let mut sid: JET_SESID = 0;
        assert_eq!(JetBeginSessionA(inst, &mut sid, null(), null()), 0);
        let mut db: JET_DBID = 0;
        assert_eq!(
            JetCreateDatabaseA(
                sid,
                b"E:\\EsentBak\\live\\store.edb\0".as_ptr(),
                null(),
                &mut db,
                0
            ),
            0
        );
        let mut tid: JET_TABLEID = 0;
        assert_eq!(JetCreateTableA(sid, db, b"Items\0".as_ptr(), 0, 0, &mut tid), 0);
        let mut col_id: u32 = 0;
        let def = JET_COLUMNDEF {
            cbStruct: 28,
            columnid: 0,
            coltyp: 4,
            wCountry: 0,
            langid: 0,
            cp: 0,
            wCollate: 0,
            cbMax: 4,
            grbit: 1,
        };
        assert_eq!(
            JetAddColumnA(sid, tid, b"Val\0".as_ptr(), &def, null(), 0, &mut col_id),
            0
        );
        assert_eq!(JetBeginTransaction(sid), 0);
        assert_eq!(JetPrepareUpdate(sid, tid, JET_prepInsert), 0);
        let v1: u32 = 0x1357_2468;
        assert_eq!(
            JetSetColumn(sid, tid, col_id, (&v1 as *const u32).cast(), 4, 0, null()),
            0
        );
        assert_eq!(JetUpdate(sid, tid, null_mut(), 0, null_mut()), 0);
        assert_eq!(JetCommitTransaction(sid, 0), 0);

        // Incremental backup is explicitly rejected instead of writing empty
        // synthetic log stubs and silently losing post-full-backup commits.
        assert_eq!(
            JetBackupInstanceA(inst, b"E:\\EsentBak\\bak1\0".as_ptr(), 1, 0),
            JET_errFeatureNotAvailable
        );
        // Full backup creates ESE0/ESB0 files with no fabricated .log stubs.
        assert_eq!(
            JetBackupInstanceA(inst, b"E:\\EsentBak\\bak1\0".as_ptr(), 0, 0),
            0
        );
        for entry in std::fs::read_dir(tmp.join("bak1")).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().to_ascii_lowercase();
            assert!(!name.ends_with(".log"), "unexpected fabricated log file {name}");
        }
        // Non-empty directory rejects a second non-atomic full backup (-504).
        assert_eq!(
            JetBackupInstanceA(inst, b"E:\\EsentBak\\bak1\0".as_ptr(), 0, 0),
            -504
        );

        // Commit a new value after full backup; incremental must still be rejected
        // rather than returning success and losing v2 on restore.
        assert_eq!(JetBeginTransaction(sid), 0);
        assert_eq!(JetMove(sid, tid, JET_MoveFirst, 0), 0);
        assert_eq!(JetPrepareUpdate(sid, tid, JET_prepReplace), 0);
        let v2: u32 = 0x2468_1357;
        assert_eq!(
            JetSetColumn(sid, tid, col_id, (&v2 as *const u32).cast(), 4, 0, null()),
            0
        );
        assert_eq!(JetUpdate(sid, tid, null_mut(), 0, null_mut()), 0);
        assert_eq!(JetCommitTransaction(sid, 0), 0);
        assert_eq!(
            JetBackupInstanceW(inst, to_wide_z("E:\\EsentBak\\bak1").as_ptr(), 1, 0),
            JET_errFeatureNotAvailable
        );

        // Atomic backup stages into a temp dir and swaps atomically.
        assert_eq!(
            JetBackupInstanceA(inst, b"E:\\EsentBak\\bak1\0".as_ptr(), 4, 0),
            0
        );
        // No leftover staging directories in guest VFS parent.
        for entry in std::fs::read_dir(&tmp).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().to_string();
            assert!(!name.starts_with(".ese_atomic_"), "leftover staging dir {name}");
        }
        // Invalid combined grbit (Incremental | Atomic) rejected.
        assert_eq!(
            JetBackupInstanceA(inst, b"E:\\EsentBak\\bak1\0".as_ptr(), 5, 0),
            JET_errInvalidGrbit
        );
        assert_eq!(JetStopBackupInstance(inst), 0);

        // Cannot restore onto an already-initialized instance (-1030).
        assert_eq!(
            JetRestoreInstanceA(
                inst,
                b"E:\\EsentBak\\bak1\0".as_ptr(),
                b"E:\\EsentBak\\restored\0".as_ptr(),
                0
            ),
            JET_errAlreadyInitialized
        );

        assert_eq!(JetCloseTable(sid, tid), 0);
        assert_eq!(JetCloseDatabase(sid, db, 0), 0);
        assert_eq!(JetEndSession(sid, 0), 0);
        assert_eq!(JetTerm(inst), 0);

        // Corrupt backup is rejected BEFORE writing any output files.
        std::fs::create_dir_all(tmp.join("bak_corrupt")).unwrap();
        std::fs::copy(tmp.join("bak1/ese_backup.chk"), tmp.join("bak_corrupt/ese_backup.chk")).unwrap();
        let mut corrupt_db = std::fs::read(tmp.join("bak1/store.edb")).unwrap();
        corrupt_db[16] ^= 0xFF;
        std::fs::write(tmp.join("bak_corrupt/store.edb"), &corrupt_db).unwrap();
        let mut inst_bad: JET_INSTANCE = JET_instanceNil;
        assert_eq!(JetCreateInstanceA(&mut inst_bad, b"BakBad\0".as_ptr()), 0);
        assert_eq!(
            JetRestoreInstanceA(
                inst_bad,
                b"E:\\EsentBak\\bak_corrupt\0".as_ptr(),
                b"E:\\EsentBak\\restored_bad\0".as_ptr(),
                0
            ),
            -526
        );
        assert!(!tmp.join("restored_bad/store.edb").exists());
        assert_eq!(JetTerm(inst_bad), 0);

        // Restore into a fresh uninitialized instance at a relocated destination.
        let mut inst2: JET_INSTANCE = JET_instanceNil;
        assert_eq!(JetCreateInstanceA(&mut inst2, b"BakDst\0".as_ptr()), 0);
        assert_eq!(
            JetRestoreInstanceW(
                inst2,
                to_wide_z("E:\\EsentBak\\bak1").as_ptr(),
                to_wide_z("E:\\EsentBak\\restored").as_ptr(),
                0
            ),
            0
        );
        assert_eq!(JetInit(&mut inst2), 0);
        let mut sid2: JET_SESID = 0;
        assert_eq!(JetBeginSessionA(inst2, &mut sid2, null(), null()), 0);
        assert_eq!(
            JetAttachDatabaseA(sid2, b"E:\\EsentBak\\restored\\store.edb\0".as_ptr(), 0),
            0
        );
        let mut db2: JET_DBID = 0;
        assert_eq!(
            JetOpenDatabaseA(
                sid2,
                b"E:\\EsentBak\\restored\\store.edb\0".as_ptr(),
                null(),
                &mut db2,
                0
            ),
            0
        );
        let mut tid2: JET_TABLEID = 0;
        assert_eq!(JetOpenTableA(sid2, db2, b"Items\0".as_ptr(), null(), 0, 0, &mut tid2), 0);
        assert_eq!(JetMove(sid2, tid2, JET_MoveFirst, 0), 0);
        let mut got: u32 = 0;
        let mut actual: u32 = 0;
        assert_eq!(
            JetRetrieveColumn(
                sid2,
                tid2,
                col_id,
                (&mut got as *mut u32).cast(),
                4,
                &mut actual,
                0,
                null_mut()
            ),
            0
        );
        assert_eq!((actual, got), (4, v2));

        assert_eq!(JetCloseTable(sid2, tid2), 0);
        assert_eq!(JetCloseDatabase(sid2, db2, 0), 0);
        assert_eq!(JetEndSession(sid2, 0), 0);
        assert_eq!(JetTerm(inst2), 0);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn external_backup_streaming_and_external_restore_round_trip() {
    use std::ptr::{null, null_mut};
    let tmp = std::env::temp_dir().join(format!(
        "esent_extbak_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    crate::path::add_mount("E:\\EsentExt", &tmp);

    unsafe {
        let mut inst: JET_INSTANCE = JET_instanceNil;
        assert_eq!(JetCreateInstanceA(&mut inst, b"ExtSrc\0".as_ptr()), 0);
        assert_eq!(JetInit(&mut inst), 0);
        let mut sid: JET_SESID = 0;
        assert_eq!(JetBeginSessionA(inst, &mut sid, null(), null()), 0);
        let mut db: JET_DBID = 0;
        assert_eq!(
            JetCreateDatabaseA(
                sid,
                b"E:\\EsentExt\\src\\app.edb\0".as_ptr(),
                null(),
                &mut db,
                0
            ),
            0
        );
        let mut tid: JET_TABLEID = 0;
        assert_eq!(JetCreateTableA(sid, db, b"Notes\0".as_ptr(), 0, 0, &mut tid), 0);
        let mut col: u32 = 0;
        let def = JET_COLUMNDEF {
            cbStruct: 28,
            columnid: 0,
            coltyp: 4,
            wCountry: 0,
            langid: 0,
            cp: 0,
            wCollate: 0,
            cbMax: 4,
            grbit: 1,
        };
        assert_eq!(JetAddColumnA(sid, tid, b"N\0".as_ptr(), &def, null(), 0, &mut col), 0);
        // Keep a nontrivial payload beyond the first three pages even when
        // another test has configured the maximum 32 KiB database page size.
        let blob: Vec<u8> = (0..131072).map(|n| (n % 251) as u8).collect();
        let long_def = JET_COLUMNDEF { coltyp: 11, cbMax: blob.len() as u32, grbit: 2, ..def };
        let mut long_col = 0;
        assert_eq!(JetAddColumnA(sid, tid, b"Blob\0".as_ptr(), &long_def, null(), 0, &mut long_col), 0);
        assert_eq!(JetBeginTransaction(sid), 0);
        assert_eq!(JetPrepareUpdate(sid, tid, JET_prepInsert), 0);
        let payload: u32 = 4242;
        assert_eq!(JetSetColumn(sid, tid, long_col, blob.as_ptr().cast(), blob.len() as u32, 0, null()), 0);
        assert_eq!(
            JetSetColumn(sid, tid, col, (&payload as *const u32).cast(), 4, 0, null()),
            0
        );
        assert_eq!(JetUpdate(sid, tid, null_mut(), 0, null_mut()), 0);
        assert_eq!(JetCommitTransaction(sid, 0), 0);

        // Querying attach info without active backup returns JET_errNoBackup (-520).
        let mut needed: u32 = 0;
        assert_eq!(JetGetAttachInfoInstanceA(inst, null_mut(), 0, &mut needed), -520);
        // JET_bitBackupAtomic (4) -> JET_errInvalidGrbit; incremental (1) -> JET_errFeatureNotAvailable.
        assert_eq!(JetBeginExternalBackupInstance(inst, 4), JET_errInvalidGrbit);
        assert_eq!(JetBeginExternalBackupInstance(inst, 1), JET_errFeatureNotAvailable);
        assert_eq!(JetBeginExternalBackupInstance(inst, 0), 0);
        // Second concurrent external backup returns JET_errBackupInProgress (-505).
        assert_eq!(JetBeginExternalBackupInstance(inst, 0), -505);

        // Size query succeeds even with 0-byte buffer (documented ESE behavior).
        assert_eq!(JetGetAttachInfoInstanceA(inst, null_mut(), 0, &mut needed), 0);
        assert!(needed > 8);
        // Truncated copy must be double-NUL terminated for both A and W.
        let mut trunc_a = [0xEEu8; 10];
        let mut actual_a = 0u32;
        assert_eq!(
            JetGetAttachInfoInstanceA(inst, trunc_a.as_mut_ptr().add(1), 8, &mut actual_a),
            0
        );
        assert_eq!(actual_a, needed);
        assert_eq!((trunc_a[0], trunc_a[7], trunc_a[8], trunc_a[9]), (0xEE, 0, 0, 0xEE));

        let mut trunc_w = [0xDDu8; 12];
        let mut actual_w = 0u32;
        assert_eq!(
            JetGetAttachInfoInstanceW(inst, trunc_w.as_mut_ptr().add(1).cast(), 10, &mut actual_w),
            0
        );
        assert!(actual_w > 10);
        assert_eq!(
            (trunc_w[0], trunc_w[7], trunc_w[8], trunc_w[9], trunc_w[10], trunc_w[11]),
            (0xDD, 0, 0, 0, 0, 0xDD)
        );

        let mut attach_buf = vec![0u8; needed as usize + 2];
        assert_eq!(
            JetGetAttachInfoInstanceA(inst, attach_buf.as_mut_ptr().add(1), needed, &mut needed),
            0
        );
        let first_path = read_ansi_z(attach_buf.as_ptr().add(1), needed as usize);
        assert_eq!(first_path, "E:\\EsentExt\\src\\app.edb");

        // Open and stream the database file in chunks into a guest VFS file.
        let mut hf: usize = 0;
        let mut sz_lo: u32 = 0;
        let mut sz_hi: u32 = 0;
        // Fabricated synthetic .log files must not exist.
        assert_eq!(
            JetOpenFileInstanceA(
                inst,
                b".\\edb00001.log\0".as_ptr(),
                &mut hf,
                &mut sz_lo,
                &mut sz_hi
            ),
            JET_errFileNotFound
        );
        assert_eq!(
            JetOpenFileInstanceA(
                inst,
                b"E:\\EsentExt\\src\\app.edb\0".as_ptr(),
                &mut hf,
                &mut sz_lo,
                &mut sz_hi
            ),
            0
        );
        assert!(sz_lo >= 4096 && sz_hi == 0);
        let mut streamed = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let mut got = 0u32;
            assert_eq!(
                JetReadFileInstance(inst, hf, chunk.as_mut_ptr().cast(), 1024, &mut got),
                0
            );
            if got == 0 {
                break;
            }
            streamed.extend_from_slice(&chunk[..got as usize]);
        }
        assert_eq!(streamed.len(), sz_lo as usize);
        assert_eq!(JetCloseFileInstance(inst, hf), 0);
        assert_eq!(JetCloseFileInstance(inst, hf), JET_errInvalidParameter);

        let start = 3 * 32768;
        let path = attach_buf.as_ptr().add(1);
        let mut high = -1;
        let mut low = 0;
        let mut resumed = 0;
        assert_eq!(
            JetOpenFileSectionInstanceA(inst, path, &mut resumed, 0, 1, start + 1, &mut low, &mut high),
            JET_errInvalidParameter
        );
        assert_eq!((resumed, low, high), (0, 0, -1));
        assert_eq!(
            JetOpenFileSectionInstanceA(inst, path, &mut resumed, 0, 1, start, &mut low, &mut high),
            0
        );
        assert_eq!((low, high), (sz_lo, 0));
        let mut got = 0;
        assert_eq!(JetReadFileInstance(inst, resumed, chunk.as_mut_ptr().cast(), 1024, &mut got), 0);
        assert_eq!(got, 1024);
        assert_eq!(chunk, streamed[start as usize..][..1024]);
        assert_eq!(JetCloseFileInstance(inst, resumed), 0);

        // Write streamed image to a relocated guest VFS file.
        let copy_host = tmp.join("ext_copy.edb");
        std::fs::write(&copy_host, &streamed).unwrap();

        // Log info reports empty log list and zero replay generations (0..0).
        let mut log_info = [0u8; 20];
        let mut log_needed = 0u32;
        assert_eq!(
            JetGetLogInfoInstance2W(
                inst,
                null_mut(),
                0,
                &mut log_needed,
                log_info.as_mut_ptr().cast()
            ),
            0
        );
        assert_eq!(log_needed, 4);
        assert_eq!(u32::from_le_bytes(log_info[0..4].try_into().unwrap()), 20);
        assert_eq!(u32::from_le_bytes(log_info[4..8].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(log_info[8..12].try_into().unwrap()), 0);
        let mut trunc_needed = 0u32;
        assert_eq!(
            JetGetTruncateLogInfoInstanceA(inst, null_mut(), 0, &mut trunc_needed),
            0
        );
        assert_eq!(trunc_needed, 2);
        assert_eq!(JetTruncateLogInstance(inst), 0);
        assert_eq!(JetEndExternalBackupInstance2(inst, 1), 0);

        // External restore onto an already-initialized instance must fail.
        let old_w = to_wide_z("E:\\EsentExt\\src\\app.edb");
        let new_w = to_wide_z("E:\\EsentExt\\ext_copy.edb");
        let rstmap = [old_w.as_ptr() as usize, new_w.as_ptr() as usize];
        assert_eq!(
            JetExternalRestore2W(
                null(),
                null(),
                rstmap.as_ptr().cast(),
                1,
                null(),
                log_info.as_mut_ptr().cast(),
                to_wide_z("ExtSrc").as_ptr(),
                null(),
                null(),
                0
            ),
            JET_errAlreadyInitialized
        );

        assert_eq!(JetCloseTable(sid, tid), 0);
        assert_eq!(JetCloseDatabase(sid, db, 0), 0);
        assert_eq!(JetEndSession(sid, 0), 0);
        assert_eq!(JetTerm(inst), 0);

        // External restore must reject log/checkpoint paths or non-zero log ranges
        // rather than silently ignoring them and losing data.
        let mut inst2: JET_INSTANCE = JET_instanceNil;
        assert_eq!(JetCreateInstanceA(&mut inst2, b"ExtDst\0".as_ptr()), 0);
        assert_eq!(
            JetExternalRestore2W(
                null(),
                to_wide_z("E:\\EsentExt\\logs").as_ptr(),
                rstmap.as_ptr().cast(),
                1,
                null(),
                log_info.as_mut_ptr().cast(),
                to_wide_z("ExtDst").as_ptr(),
                null(),
                null(),
                0
            ),
            JET_errFeatureNotAvailable
        );
        assert_eq!(
            JetExternalRestore2W(
                null(),
                null(),
                rstmap.as_ptr().cast(),
                1,
                to_wide_z("E:\\EsentExt\\bak_logs").as_ptr(),
                log_info.as_mut_ptr().cast(),
                to_wide_z("ExtDst").as_ptr(),
                null(),
                null(),
                0
            ),
            JET_errFeatureNotAvailable
        );
        let mut nonzero_log = log_info;
        nonzero_log[4..8].copy_from_slice(&1u32.to_le_bytes());
        nonzero_log[8..12].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(
            JetExternalRestore2W(
                null(),
                null(),
                rstmap.as_ptr().cast(),
                1,
                null(),
                nonzero_log.as_mut_ptr().cast(),
                to_wide_z("ExtDst").as_ptr(),
                null(),
                null(),
                0
            ),
            JET_errFeatureNotAvailable
        );
        assert_eq!(
            JetExternalRestoreA(
                null(),
                null(),
                null(),
                0,
                null(),
                0,
                0,
                0
            ),
            JET_errFeatureNotAvailable
        );

        // Valid self-contained external restore (no log replay requested).
        assert_eq!(
            JetExternalRestore2W(
                null(),
                null(),
                rstmap.as_ptr().cast(),
                1,
                null(),
                log_info.as_mut_ptr().cast(),
                to_wide_z("ExtDst").as_ptr(),
                null(),
                null(),
                0
            ),
            0
        );
        assert_eq!(JetInit(&mut inst2), 0);
        let mut sid2: JET_SESID = 0;
        assert_eq!(JetBeginSessionA(inst2, &mut sid2, null(), null()), 0);
        assert_eq!(JetAttachDatabaseW(sid2, new_w.as_ptr(), 0), 0);
        let mut db2: JET_DBID = 0;
        assert_eq!(JetOpenDatabaseW(sid2, new_w.as_ptr(), null(), &mut db2, 0), 0);
        let mut tid2: JET_TABLEID = 0;
        assert_eq!(JetOpenTableA(sid2, db2, b"Notes\0".as_ptr(), null(), 0, 0, &mut tid2), 0);
        assert_eq!(JetMove(sid2, tid2, JET_MoveFirst, 0), 0);
        let mut val = 0u32;
        assert_eq!(
            JetRetrieveColumn(
                sid2,
                tid2,
                col,
                (&mut val as *mut u32).cast(),
                4,
                null_mut(),
                0,
                null_mut()
            ),
            0
        );
        assert_eq!(val, 4242);

        assert_eq!(JetCloseTable(sid2, tid2), 0);
        assert_eq!(JetCloseDatabase(sid2, db2, 0), 0);
        assert_eq!(JetEndSession(sid2, 0), 0);
        assert_eq!(JetTerm(inst2), 0);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn os_snapshot_and_maintenance_diagnostics_work() {
    use std::ptr::{null, null_mut};
    unsafe {
        let mut inst: JET_INSTANCE = JET_instanceNil;
        assert_eq!(JetCreateInstanceA(&mut inst, b"SnapMaint\0".as_ptr()), 0);
        assert_eq!(JetInit(&mut inst), 0);
        let mut sid: JET_SESID = 0;
        let mut sid2: JET_SESID = 0;
        assert_eq!(JetBeginSessionA(inst, &mut sid, null(), null()), 0);
        assert_eq!(JetDupSession(sid, &mut sid2), 0);
        let mut db: JET_DBID = 0;
        assert_eq!(
            JetCreateDatabaseA(sid, b"Maint.edb\0".as_ptr(), null(), &mut db, 0),
            0
        );
        let mut tid: JET_TABLEID = 0;
        assert_eq!(JetCreateTableA(sid, db, b"Rows\0".as_ptr(), 0, 0, &mut tid), 0);
        let mut col: u32 = 0;
        let def = JET_COLUMNDEF {
            cbStruct: 28,
            columnid: 0,
            coltyp: 4,
            wCountry: 0,
            langid: 0,
            cp: 0,
            wCollate: 0,
            cbMax: 4,
            grbit: 1,
        };
        assert_eq!(JetAddColumnA(sid, tid, b"K\0".as_ptr(), &def, null(), 0, &mut col), 0);
        assert_eq!(
            JetCreateIndexA(sid, tid, b"PK\0".as_ptr(), 3, b"+K\0\0".as_ptr(), 4, 80),
            0
        );
        assert_eq!(JetPrepareUpdate(sid, tid, JET_prepInsert), 0);
        let v = 77u32;
        assert_eq!(JetSetColumn(sid, tid, col, (&v as *const u32).cast(), 4, 0, null()), 0);
        assert_eq!(JetUpdate(sid, tid, null_mut(), 0, null_mut()), 0);
        assert_eq!(JetMove(sid, tid, JET_MoveFirst, 0), 0);

        // JetGetCursorInfo detects both explicit write locks and concurrent dirty transactions.
        assert_eq!(JetGetCursorInfo(sid, tid, null_mut(), 0, 0), 0);
        let mut db_s2: JET_DBID = 0;
        let mut tid_s2: JET_TABLEID = 0;
        assert_eq!(JetOpenDatabaseA(sid2, b"Maint.edb\0".as_ptr(), null(), &mut db_s2, 0), 0);
        assert_eq!(JetOpenTableA(sid2, db_s2, b"Rows\0".as_ptr(), null(), 0, 0, &mut tid_s2), 0);
        assert_eq!(JetMove(sid2, tid_s2, JET_MoveFirst, 0), 0);
        assert_eq!(JetBeginTransaction(sid2), 0);
        assert_eq!(JetGetLock(sid2, tid_s2, 2), 0);
        assert_eq!(JetGetCursorInfo(sid, tid, null_mut(), 0, 0), -1102);
        assert_eq!(JetRollback(sid2, 0), 0);
        assert_eq!(JetGetCursorInfo(sid, tid, null_mut(), 0, 0), 0);

        // Dirty uncommitted update in sid2 also reports write conflict to sid.
        assert_eq!(JetBeginTransaction(sid2), 0);
        assert_eq!(JetPrepareUpdate(sid2, tid_s2, JET_prepInsert), 0);
        let v_other = 88u32;
        assert_eq!(JetSetColumn(sid2, tid_s2, col, (&v_other as *const u32).cast(), 4, 0, null()), 0);
        assert_eq!(JetUpdate(sid2, tid_s2, null_mut(), 0, null_mut()), 0);
        assert_eq!(JetGetCursorInfo(sid, tid, null_mut(), 0, 0), -1102);
        assert_eq!(JetRollback(sid2, 0), 0);
        assert_eq!(JetGetCursorInfo(sid, tid, null_mut(), 0, 0), 0);

        // JetComputeStats updates table/index page statistics observable via JetGetTableInfo/JetGetObjectInfo.
        let mut obj_before = [0u8; 40];
        assert_eq!(JetGetTableInfoA(sid, tid, obj_before.as_mut_ptr().cast(), 40, 0), 0);
        assert_eq!(u32::from_le_bytes(obj_before[36..40].try_into().unwrap()), 0);

        // JetGetThreadStats validates exact cb_max (32 or 48) and zeroes tail padding.
        let mut ts_before = [0xCCu8; 50];
        assert_eq!(JetGetThreadStats(ts_before.as_mut_ptr().add(1).cast(), 31), JET_errInvalidBufferSize);
        assert_eq!(JetGetThreadStats(ts_before.as_mut_ptr().add(1).cast(), 40), JET_errInvalidBufferSize);
        assert_eq!(JetGetThreadStats(ts_before.as_mut_ptr().add(1).cast(), 49), JET_errInvalidBufferSize);
        assert_eq!(JetGetThreadStats(ts_before.as_mut_ptr().add(1).cast(), 32), 0);
        assert_eq!(u32::from_le_bytes(ts_before[1..5].try_into().unwrap()), 32);
        let ref_before = u32::from_le_bytes(ts_before[5..9].try_into().unwrap());
        assert_eq!(JetComputeStats(sid, tid), 0);
        let mut obj_after = [0u8; 40];
        assert_eq!(JetGetTableInfoA(sid, tid, obj_after.as_mut_ptr().cast(), 40, 0), 0);
        assert!(u32::from_le_bytes(obj_after[36..40].try_into().unwrap()) >= 1);
        let mut obj_info = [0u8; 40];
        assert_eq!(
            JetGetObjectInfoA(sid, db, 1, null(), b"Rows\0".as_ptr(), obj_info.as_mut_ptr().cast(), 40, 0),
            0
        );
        assert!(u32::from_le_bytes(obj_info[36..40].try_into().unwrap()) >= 1);

        let mut ts_after = [0xCCu8; 50];
        assert_eq!(JetGetThreadStats(ts_after.as_mut_ptr().add(1).cast(), 48), 0);
        assert_eq!(u32::from_le_bytes(ts_after[1..5].try_into().unwrap()), 48);
        let ref_after = u32::from_le_bytes(ts_after[5..9].try_into().unwrap());
        assert!(ref_after > ref_before);
        // Tail padding at offsets 44..48 (indices 45..49) must be explicitly zeroed.
        assert_eq!(&ts_after[45..49], &[0, 0, 0, 0]);
        assert_eq!((ts_after[0], ts_after[49]), (0xCC, 0xCC));

        // JetGetInstanceMiscInfo (exact 28-byte JET_SIGNATURE) uses wall-clock time & guest computer_name.
        let mut sig = [0u8; 30];
        assert_eq!(JetGetInstanceMiscInfo(inst, sig.as_mut_ptr().add(1).cast(), 27, 0), JET_errInvalidBufferSize);
        assert_eq!(JetGetInstanceMiscInfo(inst, sig.as_mut_ptr().add(1).cast(), 29, 0), JET_errInvalidBufferSize);
        assert_eq!(JetGetInstanceMiscInfo(inst, sig.as_mut_ptr().add(1).cast(), 28, 0), 0);
        assert_ne!(u32::from_le_bytes(sig[1..5].try_into().unwrap()), 0);
        let (day, month, year) = (sig[8], sig[9], sig[10]);
        assert!((1..=31).contains(&day) && (1..=12).contains(&month) && year >= 120);
        let expected_host = crate::config::app_config().computer_name;
        let expected_prefix = &expected_host.as_bytes()[..expected_host.len().min(15)];
        assert_eq!(&sig[13..13 + expected_prefix.len()], expected_prefix);
        assert_eq!(sig[13 + expected_prefix.len()], 0);

        // Online defragmentation preserves input-only pc_passes/pc_seconds on BatchStart,
        // clears defrag_active after synchronous completion, and rejects B-tree-only flags.
        let mut passes = 3u32;
        let mut secs = 99u32;
        assert_eq!(JetDefragmentA(sid, db, b"Rows\0".as_ptr(), &mut passes, &mut secs, 1), 0);
        assert_eq!((passes, secs), (3, 99));
        // Second BatchStart must NOT fail with JET_wrnDefragAlreadyRunning (not stuck).
        assert_eq!(JetDefragmentA(sid, db, null(), null_mut(), null_mut(), 1), 0);
        // Synchronous pass already completed, so BatchStop reports JET_wrnDefragNotRunning.
        assert_eq!(JetDefragment3A(sid, b"Maint.edb\0".as_ptr(), null(), null_mut(), null_mut(), 0, null(), 2), 2001);
        // Unsupported B-tree-only flags rejected.
        assert_eq!(JetDefragmentA(sid, db, null(), null_mut(), null_mut(), 1 | 0x40), JET_errFeatureNotAvailable);

        // OS Snapshot: reject unsupported incremental snapshot flag.
        let mut bad_snap: usize = 0;
        assert_eq!(JetOSSnapshotPrepare(&mut bad_snap, 1), JET_errFeatureNotAvailable);
        assert_eq!(JetOSSnapshotPrepare(&mut bad_snap, 3), JET_errInvalidGrbit);

        // Prepare a dirty transaction on sid2 BEFORE freeze; commit must fail while frozen.
        assert_eq!(JetBeginTransaction(sid2), 0);
        assert_eq!(JetPrepareUpdate(sid2, tid_s2, JET_prepInsert), 0);
        let v_frozen = 99u32;
        assert_eq!(JetSetColumn(sid2, tid_s2, col, (&v_frozen as *const u32).cast(), 4, 0, null()), 0);
        assert_eq!(JetUpdate(sid2, tid_s2, null_mut(), 0, null_mut()), 0);

        // OS Snapshot full lifecycle with ContinueAfterThaw + real freeze enforcement.
        let mut snap: usize = 0;
        assert_eq!(JetOSSnapshotPrepare(&mut snap, 4), 0);
        assert_eq!(JetOSSnapshotPrepareInstance(snap, inst, 0), 0);
        let mut count = 0u32;
        let mut info: *mut c_void = null_mut();
        assert_eq!(JetOSSnapshotFreezeA(snap, &mut count, &mut info, 0), 0);
        assert!(count == 1 && !info.is_null());
        assert_eq!(JetFreeBuffer(info), 0);

        // Reads succeed while frozen, but writes/DDL/commits/maintenance are rejected (-2403).
        let mut read_v = 0u32;
        assert_eq!(
            JetRetrieveColumn(sid, tid, col, (&mut read_v as *mut u32).cast(), 4, null_mut(), 0, null_mut()),
            0
        );
        assert_eq!(read_v, 77);
        assert_eq!(JetCommitTransaction(sid2, 0), -2403);
        assert_eq!(JetPrepareUpdate(sid, tid, JET_prepInsert), -2403);
        assert_eq!(JetDelete(sid, tid), -2403);
        let mut blocked_tid: JET_TABLEID = 0;
        assert_eq!(JetCreateTableA(sid, db, b"FrozenTbl\0".as_ptr(), 0, 0, &mut blocked_tid), -2403);
        assert_eq!(JetComputeStats(sid, tid), -2403);
        assert_eq!(JetDefragmentA(sid, db, null(), null_mut(), null_mut(), 1), -2403);

        let mut count2 = 0u32;
        let mut info2: *mut c_void = null_mut();
        assert_eq!(JetOSSnapshotGetFreezeInfoW(snap, &mut count2, &mut info2, 0), 0);
        assert!(count2 == 1 && !info2.is_null());
        assert_eq!(JetFreeBuffer(info2), 0);
        assert_eq!(JetOSSnapshotThaw(snap, 0), 0);
        // After thaw, previously-blocked dirty transaction commits cleanly.
        assert_eq!(JetCommitTransaction(sid2, 0), 0);
        assert_eq!(JetOSSnapshotTruncateLogInstance(snap, inst, 0), 0);
        assert_eq!(JetOSSnapshotEnd(snap, 0), 0);
        assert_eq!(JetOSSnapshotAbort(snap, 0), -2404);

        assert_eq!(JetCloseTable(sid2, tid_s2), 0);
        assert_eq!(JetCloseDatabase(sid2, db_s2, 0), 0);

        // Offline JetCompact rejects JET_bitCompactRepair (0x40) and compacts cleanly with 0.
        assert_eq!(JetCloseTable(sid, tid), 0);
        assert_eq!(JetCloseDatabase(sid, db, 0), 0);
        assert_eq!(
            JetCompactA(
                sid,
                b"Maint.edb\0".as_ptr(),
                b"MaintRepair.edb\0".as_ptr(),
                0,
                null(),
                0x40
            ),
            JET_errFeatureNotAvailable
        );
        assert_eq!(
            JetCompactA(
                sid,
                b"Maint.edb\0".as_ptr(),
                b"MaintCompact.edb\0".as_ptr(),
                0,
                null(),
                0
            ),
            0
        );
        assert_eq!(JetAttachDatabaseA(sid, b"MaintCompact.edb\0".as_ptr(), 0), 0);
        let mut cdb: JET_DBID = 0;
        assert_eq!(JetOpenDatabaseA(sid, b"MaintCompact.edb\0".as_ptr(), null(), &mut cdb, 0), 0);
        let mut ctid: JET_TABLEID = 0;
        assert_eq!(JetOpenTableA(sid, cdb, b"Rows\0".as_ptr(), null(), 0, 0, &mut ctid), 0);
        assert_eq!(JetMove(sid, ctid, JET_MoveFirst, 0), 0);
        let mut cv = 0u32;
        assert_eq!(JetRetrieveColumn(sid, ctid, col, (&mut cv as *mut u32).cast(), 4, null_mut(), 0, null_mut()), 0);
        assert_eq!(cv, 77);
        assert_eq!(JetCloseTable(sid, ctid), 0);
        assert_eq!(JetCloseDatabase(sid, cdb, 0), 0);
        assert_eq!(JetEndSession(sid2, 0), 0);
        assert_eq!(JetEndSession(sid, 0), 0);
        assert_eq!(JetTerm(inst), 0);
    }
}

#[test]
fn os_snapshot_freeze_propagates_vfs_flush_error_and_rolls_back() {
    use std::ptr::{null, null_mut};
    let tmp = std::env::temp_dir().join(format!(
        "esent_snaperr_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    // Create a directory at the exact target DB path so VFS file sync fails.
    std::fs::create_dir_all(tmp.join("blocked.edb")).unwrap();
    crate::path::add_mount("E:\\EsentSnapErr", &tmp);

    unsafe {
        let mut inst: JET_INSTANCE = JET_instanceNil;
        assert_eq!(JetCreateInstanceA(&mut inst, b"SnapErr\0".as_ptr()), 0);
        assert_eq!(JetInit(&mut inst), 0);
        let mut sid: JET_SESID = 0;
        assert_eq!(JetBeginSessionA(inst, &mut sid, null(), null()), 0);
        let mut db: JET_DBID = 0;
        assert_eq!(
            JetCreateDatabaseA(sid, b"E:\\EsentSnapErr\\blocked.edb\0".as_ptr(), null(), &mut db, 0),
            0
        );
        let mut snap: usize = 0;
        assert_eq!(JetOSSnapshotPrepare(&mut snap, 0), 0);
        assert_eq!(JetOSSnapshotPrepareInstance(snap, inst, 0), 0);
        let mut count = 0u32;
        let mut info: *mut c_void = null_mut();
        // VFS sync fails with JET_errFileAccessDenied (-1032) and must roll back freeze.
        assert_eq!(JetOSSnapshotFreezeA(snap, &mut count, &mut info, 0), -1032);
        // Instance is not stuck frozen: creating a table succeeds.
        let mut tid: JET_TABLEID = 0;
        assert_eq!(JetCreateTableA(sid, db, b"Unfrozen\0".as_ptr(), 0, 0, &mut tid), 0);
        assert_eq!(JetOSSnapshotAbort(snap, 0), 0);
        assert_eq!(JetCloseTable(sid, tid), 0);
        assert_eq!(JetCloseDatabase(sid, db, 0), 0);
        assert_eq!(JetEndSession(sid, 0), 0);
        assert_eq!(JetTerm(inst), 0);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn new_database_exports_present_in_esent_table() {
    for sym in [
        "JetBackup", "JetBackupA", "JetBackupW",
        "JetBackupInstance", "JetBackupInstanceA", "JetBackupInstanceW",
        "JetStopBackup", "JetStopBackupInstance",
        "JetRestore", "JetRestoreA", "JetRestoreW",
        "JetRestore2", "JetRestore2A", "JetRestore2W",
        "JetRestoreInstance", "JetRestoreInstanceA", "JetRestoreInstanceW",
        "JetBeginExternalBackup", "JetBeginExternalBackupInstance",
        "JetEndExternalBackup", "JetEndExternalBackupInstance", "JetEndExternalBackupInstance2",
        "JetGetAttachInfo", "JetGetAttachInfoA", "JetGetAttachInfoW",
        "JetGetAttachInfoInstance", "JetGetAttachInfoInstanceA", "JetGetAttachInfoInstanceW",
        "JetGetLogInfo", "JetGetLogInfoA", "JetGetLogInfoW",
        "JetGetLogInfoInstance", "JetGetLogInfoInstanceA", "JetGetLogInfoInstanceW",
        "JetGetLogInfoInstance2", "JetGetLogInfoInstance2A", "JetGetLogInfoInstance2W",
        "JetGetTruncateLogInfoInstance", "JetGetTruncateLogInfoInstanceA", "JetGetTruncateLogInfoInstanceW",
        "JetTruncateLog", "JetTruncateLogInstance",
        "JetOpenFile", "JetOpenFileA", "JetOpenFileW",
        "JetOpenFileInstance", "JetOpenFileInstanceA", "JetOpenFileInstanceW",
        "JetReadFile", "JetReadFileInstance",
        "JetCloseFile", "JetCloseFileInstance",
        "JetExternalRestore", "JetExternalRestoreA", "JetExternalRestoreW",
        "JetExternalRestore2", "JetExternalRestore2A", "JetExternalRestore2W",
        "JetOSSnapshotPrepare", "JetOSSnapshotPrepareInstance",
        "JetOSSnapshotFreeze", "JetOSSnapshotFreezeA", "JetOSSnapshotFreezeW",
        "JetOSSnapshotGetFreezeInfo", "JetOSSnapshotGetFreezeInfoA", "JetOSSnapshotGetFreezeInfoW",
        "JetOSSnapshotThaw", "JetOSSnapshotTruncateLog", "JetOSSnapshotTruncateLogInstance",
        "JetOSSnapshotEnd", "JetOSSnapshotAbort",
        "JetCompact", "JetCompactA", "JetCompactW",
        "JetDefragment", "JetDefragmentA", "JetDefragmentW",
        "JetDefragment2", "JetDefragment2A", "JetDefragment2W",
        "JetDefragment3", "JetDefragment3A", "JetDefragment3W",
        "JetComputeStats", "JetGetCursorInfo", "JetGetInstanceMiscInfo",
        "JetGetThreadStats",
    ] {
        assert!(
            crate::lookup("esent.dll", sym).is_some_and(|p| !crate::is_wine_stub(p)),
            "missing provider for esent.dll!{sym}"
        );
    }
    assert!(crate::lookup("esent.dll", "JetConfigureProcessForCrashDump")
        .is_some_and(|p| !crate::is_wine_stub(p)));
}

#[test]
fn surrogate_backup_lifecycle_and_validation() {
    use std::ptr::{null, null_mut};
    unsafe {
        let mut inst = JET_instanceNil;
        assert_eq!(JetCreateInstanceA(&mut inst, b"SurrBak\0".as_ptr()), 0);
        // Uninitialized instance rejected
        assert_eq!(JetBeginSurrogateBackup(inst, 1, 1, 0), JET_errNotInitialized);
        assert_eq!(JetInit(&mut inst), 0);

        let mut sid = JET_sesidNil;
        assert_eq!(JetBeginSessionA(inst, &mut sid, null(), null()), 0);
        let mut db = 0u32;
        assert_eq!(JetCreateDatabaseA(sid, b"surr.edb\0".as_ptr(), null(), &mut db, 0), 0);
        let mut tid = 0usize;
        assert_eq!(JetCreateTableA(sid, db, b"T\0".as_ptr(), 0, 80, &mut tid), 0);
        let def = JET_COLUMNDEF {
            cbStruct: 28,
            columnid: 0,
            coltyp: 4,
            wCountry: 0,
            langid: 0,
            cp: 0,
            wCollate: 0,
            cbMax: 4,
            grbit: COLUMN_FIXED,
        };
        let mut cid = 0u32;
        assert_eq!(JetAddColumnA(sid, tid, b"V\0".as_ptr(), &def, null(), 0, &mut cid), 0);

        // Two dirty commits advance log_gen_high to >= 3
        for v in [1u32, 2u32] {
            assert_eq!(JetBeginTransaction(sid), 0);
            assert_eq!(JetPrepareUpdate(sid, tid, JET_prepInsert), 0);
            assert_eq!(JetSetColumn(sid, tid, cid, (&v as *const u32).cast(), 4, 0, null()), 0);
            assert_eq!(JetUpdate(sid, tid, null_mut(), 0, null_mut()), 0);
            assert_eq!(JetCommitTransaction(sid, 0), 0);
        }

        // Negative checks: invalid range, ahead of tip, bad grbit, end without begin
        assert_eq!(JetBeginSurrogateBackup(inst, 3, 2, 0), JET_errInvalidParameter);
        assert_eq!(JetBeginSurrogateBackup(inst, 1, 999, 0), JET_errInvalidParameter);
        assert_eq!(JetBeginSurrogateBackup(inst, 1, 2, 0x8000), JET_errInvalidGrbit);
        assert_eq!(JetEndSurrogateBackup(inst, 1), -520); // JET_errNoBackup

        // Begin -> concurrent begin rejected -> invalid end grbits -> abort end
        assert_eq!(JetBeginSurrogateBackup(inst, 1, 2, 0), 0);
        assert_eq!(JetBeginSurrogateBackup(inst, 1, 2, 0), -505); // JET_errBackupInProgress
        assert_eq!(JetEndSurrogateBackup(inst, 0), JET_errInvalidParameter);
        assert_eq!(JetEndSurrogateBackup(inst, 3), JET_errInvalidParameter);
        assert_eq!(JetEndSurrogateBackup(inst, 2), 0); // JET_bitBackupEndAbort

        // Normal completion advances log_gen_low
        assert_eq!(JetBeginSurrogateBackup(inst, 1, 2, 0), 0);
        assert_eq!(JetEndSurrogateBackup(inst, 1), 0); // JET_bitBackupEndNormal
        assert_eq!(JetEndSurrogateBackup(inst, 1), -520);

        assert_eq!(JetCloseTable(sid, tid), 0);
        assert_eq!(JetCloseDatabase(sid, db, 0), 0);
        assert_eq!(JetEndSession(sid, 0), 0);
        assert_eq!(JetTerm(inst), 0);
    }
}

#[test]
fn database_scan_callback_and_continuous_stop() {
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

    static SCAN_CB_COUNT: AtomicU32 = AtomicU32::new(0);
    static SCAN_REENTER_RC: AtomicI32 = AtomicI32::new(0);

    unsafe extern "win64" fn scan_cb(
        sid: JET_SESID,
        dbid: JET_DBID,
        _tid: JET_TABLEID,
        cbtyp: u32,
        arg1: *mut c_void,
        arg2: *mut c_void,
        _ctx: *mut c_void,
        _unused: usize,
    ) -> JET_ERR {
        if cbtyp == 0x8000 && !arg1.is_null() && !arg2.is_null() {
            let cpg = arg2.cast::<u32>().read_unaligned();
            if cpg >= 1 {
                SCAN_CB_COUNT.fetch_add(1, Ordering::SeqCst);
                let rc = JetDatabaseScan(sid, dbid, null_mut(), 0, 0, 0x10);
                SCAN_REENTER_RC.store(rc, Ordering::SeqCst);
            }
        }
        0
    }

    unsafe {
        let mut inst = JET_instanceNil;
        assert_eq!(JetCreateInstanceA(&mut inst, b"ScanInst\0".as_ptr()), 0);
        assert_eq!(JetInit(&mut inst), 0);
        let mut sid = JET_sesidNil;
        assert_eq!(JetBeginSessionA(inst, &mut sid, null(), null()), 0);
        let mut db = 0u32;
        assert_eq!(JetCreateDatabaseA(sid, b"scan.edb\0".as_ptr(), null(), &mut db, 0), 0);

        // Negative checks: invalid grbits, stop when not running
        assert_eq!(JetDatabaseScan(sid, db, null_mut(), 0, 0, 0), JET_errInvalidGrbit);
        assert_eq!(JetDatabaseScan(sid, db, null_mut(), 0, 0, 0x30), JET_errInvalidGrbit);
        assert_eq!(JetDatabaseScan(sid, db, null_mut(), 0, 0, 0x20), 2003); // wrnDatabaseScanNotRunning

        // Single-pass scan with callback; re-entrant BatchStart sees wrnDatabaseScanAlreadyRunning
        let cb = scan_cb as *const () as usize;
        crate::register_native_va(cb as u64, cb);
        SCAN_CB_COUNT.store(0, Ordering::SeqCst);
        SCAN_REENTER_RC.store(0, Ordering::SeqCst);
        let mut secs = 5u32;
        assert_eq!(JetDatabaseScan(sid, db, &mut secs, 0, cb, 0x10), 0);
        assert_eq!(SCAN_CB_COUNT.load(Ordering::SeqCst), 1);
        assert_eq!(SCAN_REENTER_RC.load(Ordering::SeqCst), 2002);

        // Continuous scan stays active until BatchStop
        assert_eq!(JetDatabaseScan(sid, db, null_mut(), 0, 0, 0x80), 0);
        assert_eq!(JetDatabaseScan(sid, db, null_mut(), 0, 0, 0x10), 2002);
        assert_eq!(JetDatabaseScan(sid, db, &mut secs, 0, 0, 0x20), 0);
        assert_eq!(JetDatabaseScan(sid, db, null_mut(), 0, 0, 0x20), 2003);

        assert_eq!(JetCloseDatabase(sid, db, 0), 0);
        assert_eq!(JetEndSession(sid, 0), 0);
        assert_eq!(JetTerm(inst), 0);
    }
}

#[test]
fn zero_ese_new_exports_are_live_and_blocked_remain_wine_stubs() {
    for sym in [
        "DebugExtensionInitialize",
        "JetTracing",
        "JetConvertDDL", "JetConvertDDLA", "JetConvertDDLW",
        "JetBeginSurrogateBackup", "JetEndSurrogateBackup",
        "JetDatabaseScan",
        "JetGetPageInfo", "JetGetPageInfo2",
        "JetGetLogFileInfo", "JetGetLogFileInfoA", "JetGetLogFileInfoW",
        "JetRemoveLogfileA", "JetRemoveLogfileW",
        "JetGetDatabasePages",
        "JetBeginDatabaseIncrementalReseed",
        "JetBeginDatabaseIncrementalReseedA",
        "JetBeginDatabaseIncrementalReseedW",
        "JetPatchDatabasePages",
        "JetPatchDatabasePagesA",
        "JetPatchDatabasePagesW",
        "JetEndDatabaseIncrementalReseed",
        "JetEndDatabaseIncrementalReseedA",
        "JetEndDatabaseIncrementalReseedW",
        "JetDBUtilities", "JetDBUtilitiesA", "JetDBUtilitiesW",
    ] {
        assert!(
            crate::lookup("esent.dll", sym).is_some_and(|p| !crate::is_wine_stub(p)),
            "missing provider for esent.dll!{sym}"
        );
    }
    for blocked in [
        "DebugExtensionNotify", "DebugExtensionUninitialize",
        "JetAttachDatabaseWithStreaming", "JetCreateDatabaseWithStreaming",
        "JetEnableFaultInjection",
        "JetGetCounter", "JetResetCounter", "JetPrepareToCommitTransaction",
        "JetSnapshotStart", "JetSnapshotStop", "JetTest", "JetUpgradeDatabase",
    ] {
        assert!(
            crate::lookup("esent.dll", blocked).is_some_and(crate::is_wine_stub),
            "unexpected provider for blocked esent.dll!{blocked}"
        );
    }
}
