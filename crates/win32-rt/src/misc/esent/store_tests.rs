use std::ptr::{null, null_mut};

pub(super) struct Db {
    pub(super) inst: usize,
    pub(super) sid: usize,
    db: u32,
    pub(super) tid: usize,
}
impl Db {
    pub(super) unsafe fn open(name: &[u8]) -> Self {
        let mut this = Db {
            inst: JET_instanceNil,
            sid: 0,
            db: 0,
            tid: 0,
        };
        assert_eq!(name.last(), Some(&0));
        assert_eq!(JetCreateInstanceA(&mut this.inst, name.as_ptr()), 0);
        assert_eq!(JetInit(&mut this.inst), 0);
        assert_eq!(
            JetBeginSessionA(this.inst, &mut this.sid, null(), null()),
            0
        );
        assert_eq!(
            JetCreateDatabaseA(this.sid, b"test.edb\0".as_ptr(), null(), &mut this.db, 0),
            0
        );
        assert_eq!(
            JetCreateTableA(this.sid, this.db, b"Events\0".as_ptr(), 0, 0, &mut this.tid),
            0
        );
        this
    }

    pub(super) unsafe fn add(&self, name: &[u8], kind: u32, flags: u32, cap: u32) -> u32 {
        let mut id = 0;
        let mut def: JET_COLUMNDEF = std::mem::zeroed();
        def.cbStruct = 28;
        def.coltyp = kind;
        def.cbMax = cap;
        def.grbit = flags;
        assert_eq!(
            JetAddColumn(self.sid, self.tid, name.as_ptr(), &def, null(), 0, &mut id),
            0
        );
        id
    }

    unsafe fn set(&self, col: u32, value: i32) {
        assert_eq!(
            JetSetColumn(
                self.sid,
                self.tid,
                col,
                (&value as *const i32).cast(),
                4,
                0,
                null()
            ),
            0
        );
    }

    unsafe fn value_at(&self, tid: usize, id: u32) -> i32 {
        let mut x = 0i32;
        assert_eq!(
            JetRetrieveColumn(
                self.sid,
                tid,
                id,
                (&mut x as *mut i32).cast(),
                4,
                null_mut(),
                0,
                null_mut()
            ),
            0
        );
        x
    }

    unsafe fn finish(&self) -> Vec<u8> {
        let mut out = [0x55u8; 64];
        let mut n = 0;
        assert_eq!(
            JetUpdate(self.sid, self.tid, out.as_mut_ptr().cast(), 64, &mut n),
            0
        );
        assert!(n > 0 && n < 64);
        assert_eq!(out[n as usize], 0x55);
        out[..n as usize].to_vec()
    }
}
impl Drop for Db {
    fn drop(&mut self) {
        unsafe {
            JetEndSession(self.sid, 0);
            JetTerm(self.inst);
        }
    }
}

#[test]
fn failed_row_updates_keep_the_copy_and_bookmarks_survive_deletion() {
    unsafe {
        let db = Db::open(b"Bookmark\0");
        let (s, t) = (db.sid, db.tid);
        let id = db.add(b"Id\0", 4, 5, 4);
        let key = b"+Id\0\0";
        assert_eq!(
            JetCreateIndex(
                s,
                t,
                b"ById\0".as_ptr(),
                3,
                key.as_ptr(),
                key.len() as u32 - 1,
                80
            ),
            -1406
        );
        assert_eq!(
            JetCreateIndexA(
                s,
                t,
                b"ById\0".as_ptr(),
                3,
                key.as_ptr(),
                key.len() as u32,
                80
            ),
            0
        );
        assert_eq!(JetPrepareUpdate(s, t, 0), 0);
        assert_eq!(
            JetUpdate(s, t, null_mut(), 0, null_mut()),
            JET_errNullInvalid
        );
        db.set(id, -7);
        let mut short = [0xccu8; 4];
        let mut n = 0;
        assert_eq!(
            JetUpdate(s, t, short.as_mut_ptr().cast(), 4, &mut n),
            JET_errBufferTooSmall
        );
        assert_eq!(short, [0xcc; 4]);
        assert_eq!(n, 5);
        let first = db.finish();
        assert_eq!(first, [0x7f, 0x7f, 0xff, 0xff, 0xf9]);
        assert_eq!(JetPrepareUpdate(s, t, 0), 0);
        db.set(id, -7);
        assert_eq!(JetUpdate(s, t, null_mut(), 0, null_mut()), -1605);
        db.set(id, 19);
        let second = db.finish();
        assert_eq!(JetGotoBookmark(s, t, second.as_ptr().cast(), 5), 0);
        let mut dup = 0;
        assert_eq!(JetDupCursor(s, t, &mut dup, 0), 0);
        assert_eq!(db.value_at(dup, id), -7);
        assert_eq!(JetDelete(s, dup), 0);
        assert_eq!(db.value_at(t, id), 19);
        assert_eq!(JetGotoBookmark(s, t, first.as_ptr().cast(), 5), -1017);
        assert_eq!(db.value_at(t, id), 19);
        assert_eq!(JetMove(s, dup, 1, 0), 0);
        assert_eq!(db.value_at(dup, id), 19);
        assert_eq!(
            JetGetBookmark(s, t, short.as_mut_ptr().cast(), 4, &mut n),
            JET_errBufferTooSmall
        );
        assert_eq!(short, second[..4]);
        assert_eq!(JetGotoBookmark(s, t, null(), 0), -1045);
        assert_eq!(JetDeleteIndexA(s, t, b"ById\0".as_ptr()), -1405);
    }
}

#[test]
fn secondary_ranges_positions_reuse_by_id_and_reject_stale_ids() {
    unsafe {
        let db = Db::open(b"Secondary\0");
        let (s, t) = (db.sid, db.tid);
        let col = db.add(b"Value\0", 4, 1, 4);
        let mut bookmarks = Vec::new();
        for value in [2, -3, 5, 2] {
            assert_eq!(JetPrepareUpdate(s, t, 0), 0);
            db.set(col, value);
            bookmarks.push(db.finish());
        }
        let name = to_wide_z("Desc");
        let key = to_wide_z("-Value\0");
        assert_eq!(
            JetCreateIndexW(
                s,
                t,
                name.as_ptr(),
                0,
                key.as_ptr(),
                (key.len() * 2) as u32,
                90
            ),
            0
        );
        let mut id = [0xabu8; 22];
        let ptr = id.as_mut_ptr().add(1).cast::<c_void>();
        assert_eq!(
            JetGetIndexInfo(s, db.db, b"Events\0".as_ptr(), null(), ptr, 4, 7),
            0
        );
        assert_eq!(ptr.cast::<u32>().read_unaligned(), 1);
        assert_eq!(
            JetGetTableIndexInfoW(s, t, name.as_ptr(), ptr, 19, 9),
            JET_errInvalidBufferSize
        );
        assert_eq!(JetGetTableIndexInfoW(s, t, name.as_ptr(), ptr, 20, 9), 0);
        assert_eq!((id[0], id[21]), (0xab, 0xab));
        assert_eq!(JetSetCurrentIndex4A(s, t, null(), ptr, 0, 1), 0);
        assert_eq!(db.value_at(t, col), 5);
        let mut text = [0xacu8; 5];
        assert_eq!(JetGetCurrentIndex(s, t, text.as_mut_ptr(), 3), 0);
        assert_eq!(&text[..4], b"De\0\xac");
        assert_eq!(JetSetTableSequential(s, t, 1), 0);
        let mut pos = [0u32; 4];
        let pp = pos.as_mut_ptr().cast::<c_void>();
        assert_eq!(JetGetRecordPosition(s, t, pp, 15), JET_errInvalidParameter);
        assert_eq!(JetGetRecordPosition(s, t, pp, 16), 0);
        assert_eq!(pos, [16, 0, 1, 4]);
        let value = 2i32;
        assert_eq!(JetMakeKey(s, t, (&value as *const i32).cast(), 4, 1), 0);
        let mut bytes = [0xadu8; 8];
        let mut n = 0;
        assert_eq!(
            JetRetrieveKey(s, t, bytes.as_mut_ptr().cast(), 1, &mut n, 1),
            0
        );
        assert_eq!((n, bytes[0], bytes[1]), (5, 0x80, 0xad));
        assert_eq!(JetSeek(s, t, 33), 0);
        assert_eq!(JetIndexRecordCount(s, t, &mut n, 0), 0);
        assert_eq!(n, 2);
        let mut primary = [0u8; 4];
        let mut m = 0;
        assert_eq!(
            JetGetSecondaryIndexBookmark(
                s,
                t,
                bytes.as_mut_ptr().cast(),
                8,
                &mut n,
                primary.as_mut_ptr().cast(),
                4,
                &mut m,
                0
            ),
            0
        );
        assert_eq!(primary, bookmarks[0].as_slice());
        assert_eq!((n, m), (5, 4));
        assert_eq!(JetMove(s, t, 1, 0), 0);
        assert_eq!(JetMove(s, t, 1, 0), JET_errNoCurrentRecord);
        assert_eq!(JetSetIndexRange(s, t, 8), 0);
        assert_eq!(JetSetIndexRange(s, t, 8), -1906);
        assert_eq!(
            JetGotoSecondaryIndexBookmark(
                s,
                t,
                bytes.as_ptr().cast(),
                5,
                primary.as_ptr().cast(),
                4,
                0
            ),
            0
        );
        assert_eq!(JetMove(s, t, 1, 1), 0);
        assert_eq!(db.value_at(t, col), -3);
        assert_eq!(JetGotoPosition(s, t, pp), 0);
        assert_eq!(db.value_at(t, col), 5);
        assert_eq!(JetResetTableSequential(s, t, 0), 0);
        assert_eq!(JetDeleteIndexW(s, t, name.as_ptr()), -1051);
        assert_eq!(JetSetCurrentIndex2(s, t, null(), 2), 0);
        assert_eq!(db.value_at(t, col), 5);
        assert_eq!(JetDeleteIndexW(s, t, name.as_ptr()), 0);
        assert_eq!(JetSetCurrentIndex4(s, t, null(), ptr, 0, 1), -1416);
        let keys = [bookmarks[0].as_ptr().cast(), bookmarks[1].as_ptr().cast()];
        let lens = [4u32; 2];
        let mut processed = -1;
        assert_eq!(
            JetPrereadKeys(s, t, keys.as_ptr(), lens.as_ptr(), 2, &mut processed, 2),
            JET_errInvalidParameter
        );
        assert_eq!(processed, -1);
        assert_eq!(
            JetPrereadKeys(s, t, keys.as_ptr(), lens.as_ptr(), 2, &mut processed, 1),
            0
        );
        assert_eq!(processed, 2);
    }
}

#[test]
fn combined_create_is_atomic_and_renames_keep_live_cursors() {
    unsafe {
        let db = Db::open(b"Schema\0");
        let (s, d) = (db.sid, db.db);
        let mut create = [0u8; 122];
        let ptr = create.as_mut_ptr().add(1);
        let mut col = [0u8; 56];
        let mut idx = [0u8; 88];
        let mut broken = b"+X\0\0".to_vec();
        for (i, value) in [(0, 120u32), (40, 1), (56, 1)] {
            ptr.add(i).cast::<u32>().write_unaligned(value);
        }
        for (i, value) in [
            (8, b"New\0".as_ptr() as usize),
            (32, col.as_mut_ptr() as usize),
            (48, idx.as_mut_ptr() as usize),
        ] {
            ptr.add(i).cast::<usize>().write_unaligned(value);
        }
        col[..4].copy_from_slice(&56u32.to_ne_bytes());
        col[8..16].copy_from_slice(&(b"A\0".as_ptr() as usize).to_ne_bytes());
        col[16..20].copy_from_slice(&4u32.to_ne_bytes());
        idx[..4].copy_from_slice(&88u32.to_ne_bytes());
        idx[8..16].copy_from_slice(&(b"Key\0".as_ptr() as usize).to_ne_bytes());
        idx[16..24].copy_from_slice(&(broken.as_ptr() as usize).to_ne_bytes());
        idx[24..28].copy_from_slice(&4u32.to_ne_bytes());
        assert_eq!(
            JetCreateTableColumnIndex3A(s, d, ptr.cast()),
            JET_errColumnNotFound
        );
        assert_eq!(ptr.add(104).cast::<usize>().read_unaligned(), 0);
        assert_eq!(
            i32::from_ne_bytes(idx[68..72].try_into().unwrap()),
            JET_errColumnNotFound
        );
        let mut open = 0;
        assert_eq!(
            JetOpenTable(s, d, b"New\0".as_ptr(), null(), 0, 0, &mut open),
            JET_errObjectNotFound
        );
        broken[1] = b'A';
        assert_eq!(JetCreateTableColumnIndex3A(s, d, ptr.cast()), 0);
        let t = ptr.add(104).cast::<usize>().read_unaligned();
        assert_ne!(t, 0);
        assert_eq!(ptr.add(112).cast::<u32>().read_unaligned(), 3);
        let id = u32::from_ne_bytes(col[48..52].try_into().unwrap());
        assert_eq!(
            JetRenameTableA(s, d, b"New\0".as_ptr(), b"Other\0".as_ptr()),
            0
        );
        assert_eq!(
            JetRenameColumnW(s, t, to_wide_z("a").as_ptr(), to_wide_z("B").as_ptr(), 0),
            0
        );
        assert_eq!(JetDeleteColumn(s, t, b"B\0".as_ptr()), -1046);
        assert_eq!(JetDeleteIndexA(s, t, b"Key\0".as_ptr()), 0);
        let default = 72i32;
        assert_eq!(
            JetSetColumnDefaultValueA(
                s,
                d,
                b"Other\0".as_ptr(),
                b"B\0".as_ptr(),
                (&default as *const i32).cast(),
                4,
                0
            ),
            0
        );
        assert_eq!(JetPrepareUpdate(s, t, 0), 0);
        assert_eq!(JetUpdate(s, t, null_mut(), 0, null_mut()), 0);
        assert_eq!(JetMove(s, t, JET_MoveFirst, 0), 0);
        assert_eq!(db.value_at(t, id), default);
        let mut obj = [0xabu8; 42];
        let out = obj.as_mut_ptr().add(1).cast::<c_void>();
        assert_eq!(
            JetGetObjectInfo(s, d, 1, null(), b"Other\0".as_ptr(), out, 39, 0),
            JET_errBufferTooSmall
        );
        assert_eq!(obj, [0xab; 42]);
        assert_eq!(
            JetGetObjectInfoW(s, d, 1, null(), to_wide_z("Other").as_ptr(), out, 40, 0),
            0
        );
        assert_eq!(out.cast::<JetObjectInfo>().read_unaligned().records, 1);
        assert_eq!(JetDeleteColumn2A(s, t, b"B\0".as_ptr(), 1), 0);
        assert_eq!(
            JetDeleteColumnA(s, t, b"B\0".as_ptr()),
            JET_errColumnNotFound
        );
        assert_eq!((obj[0], obj[41]), (0xab, 0xab));
    }
}

#[test]
fn nested_transactions_isolate_changes_and_locks_release_on_rollback() {
    unsafe {
        let db = Db::open(b"Savepoints\0");
        let (s, t) = (db.sid, db.tid);
        let id = db.add(b"Id\0", 4, 0x11, 4);
        let version = db.add(b"Revision\0", 4, 0x9, 4);
        let value = db.add(b"Value\0", 4, 1, 4);
        assert_eq!(JetPrepareUpdate(s, t, 0), 0);
        assert_eq!(JetPrepareUpdate(s, t, 3), 0);
        assert_eq!(JetPrepareUpdate(s, t, 0), 0);
        db.set(value, 10);
        db.finish();
        assert_eq!(JetMove(s, t, JET_MoveFirst, 0), 0);
        assert_eq!((db.value_at(t, id), db.value_at(t, version)), (2, 0));
        let (mut other, mut other_db, mut other_tid) = (0, 0, 0);
        assert_eq!(JetDupSession(s, &mut other), 0);
        assert_eq!(
            JetOpenDatabase(other, b"test.edb\0".as_ptr(), null(), &mut other_db, 0),
            0
        );
        assert_eq!(
            JetOpenTable(
                other,
                other_db,
                b"Events\0".as_ptr(),
                null(),
                0,
                0,
                &mut other_tid
            ),
            0
        );
        let read = || {
            let mut n = 0i32;
            assert_eq!(
                JetRetrieveColumn(
                    other,
                    other_tid,
                    value,
                    (&mut n as *mut i32).cast(),
                    4,
                    null_mut(),
                    0,
                    null_mut()
                ),
                0
            );
            n
        };
        assert_eq!(read(), 10);
        assert_eq!(JetGetLock(s, t, 2), JET_errNotInTransaction);
        assert_eq!(JetBeginTransaction2(other, 1), 0);
        assert_eq!(JetPrepareUpdate(other, other_tid, 0), -1110);
        assert_eq!(JetGetLock(other, other_tid, 1), 0);
        assert_eq!(JetBeginTransaction(s), 0);
        assert_eq!(JetGetLock(s, t, 2), -1102);
        assert_eq!(JetPrepareUpdate(s, t, 2), -1102);
        assert_eq!(JetRollback(other, 1), 0);
        assert_eq!(JetGetLock(s, t, 2), 0);
        assert_eq!(JetBeginTransaction(other), 0);
        assert_eq!(JetGetLock(other, other_tid, 1), -1102);
        assert_eq!(JetPrepareUpdate(s, t, 2), 0);
        db.set(value, 45);
        db.finish();
        assert_eq!((db.value_at(t, value), db.value_at(t, version)), (45, 1));
        assert_eq!(read(), 10);
        assert_eq!(JetBeginTransaction(s), 0);
        let mut buf = [0xabu8; 26];
        let out = buf.as_mut_ptr().add(1).cast::<c_void>();
        assert_eq!(JetGetSessionInfo(s, out, 23, 0), JET_errBufferTooSmall);
        assert_eq!(buf, [0xab; 26]);
        assert_eq!(JetGetSessionInfo(s, out, 24, 0), 0);
        assert_eq!(out.cast::<u32>().add(1).read_unaligned(), 2);
        assert_eq!(JetPrepareUpdate(s, t, 2), 0);
        db.set(value, 88);
        db.finish();
        assert_eq!(db.value_at(t, value), 88);
        assert_eq!(JetRollback(s, 0), 0);
        assert_eq!((db.value_at(t, value), db.value_at(t, version)), (45, 1));
        assert_eq!(JetCommitTransaction(s, 0), 0);
        assert_eq!(read(), 10);
        assert_eq!(JetPrepareUpdate(other, other_tid, 2), -1102);
        assert_eq!(JetRollback(other, 0), 0);
        assert_eq!(read(), 45);
        assert_eq!(JetEndSession(other, 0), 0);
    }
}

#[test]
fn escrow_changes_are_unaligned_and_reversible_and_can_delete_on_zero() {
    unsafe {
        let db = Db::open(b"Escrow\0");
        let (s, t) = (db.sid, db.tid);
        let mut def: JET_COLUMNDEF = std::mem::zeroed();
        def.cbStruct = 28;
        def.coltyp = 4;
        def.cbMax = 4;
        def.grbit = 0x20801;
        let mut id = 0;
        let initial = 8i32.to_le_bytes();
        assert_eq!(
            JetAddColumn(
                s,
                t,
                b"Count\0".as_ptr(),
                &def,
                initial.as_ptr().cast(),
                4,
                &mut id
            ),
            0
        );
        assert_eq!(JetPrepareUpdate(s, t, 0), 0);
        db.finish();
        assert_eq!(JetMove(s, t, JET_MoveFirst, 0), 0);
        let mut saved = [0xaau8; 6];
        let mut actual = 0u32;
        let old = saved.as_mut_ptr().add(1).cast::<c_void>();
        let diff = (-3i32).to_le_bytes();
        let change = |bytes: &[u8], cap, n: &mut u32| {
            JetEscrowUpdate(s, t, id, bytes.as_ptr().cast(), 4, old, cap, n, 0)
        };
        assert_eq!(change(&diff, 4, &mut actual), JET_errNotInTransaction);
        assert_eq!(JetBeginTransaction(s), 0);
        assert_eq!(change(&diff, 3, &mut actual), JET_errInvalidBufferSize);
        assert_eq!(saved, [0xaa; 6]);
        assert_eq!(actual, 0);
        assert_eq!(change(&diff, 4, &mut actual), 0);
        assert_eq!((old.cast::<i32>().read_unaligned(), actual), (8, 4));
        assert_eq!(db.value_at(t, id), 5);
        assert_eq!(JetRollback(s, 1), 0);
        assert_eq!(db.value_at(t, id), 8);
        assert_eq!(JetBeginTransaction(s), 0);
        assert_eq!(change(&(-8i32).to_ne_bytes(), 4, &mut actual), 0);
        assert_eq!(JetCommitTransaction(s, 0), 0);
        assert_eq!(JetMove(s, t, JET_MoveFirst, 0), JET_errNoCurrentRecord);
        assert_eq!((saved[0], saved[5]), (0xaa, 0xaa));
    }
}

#[test]
fn attach_lifetime_instance_snapshots_and_page_limits_are_independent() {
    unsafe {
        let db = Db::open(b"Attachment\0");
        let (s, t, d) = (db.sid, db.tid, db.db);
        let file = b"test.edb\0".as_ptr();
        let mut n = 0;
        assert_eq!(JetSetMaxDatabaseSize(s, d, 300, 0), 0);
        assert_eq!(JetGrowDatabase(s, d, 301, &mut n), -1012);
        assert_eq!(n, 0);
        assert_eq!(JetGrowDatabase(s, d, 290, &mut n), 0);
        assert_eq!(n, 290);
        assert_eq!(JetSetMaxDatabaseSize(s, d, 256, 0), -1205);
        assert_eq!(JetGetMaxDatabaseSize(s, d, &mut n, 0), 0);
        assert_eq!(n, 300);
        let val = db.add(b"Value\0", 4, 1, 4);
        assert_eq!(JetPrepareUpdate(s, t, 0), 0);
        db.set(val, 74);
        db.finish();
        let out = (&mut n as *mut u32).cast::<c_void>();
        assert_eq!(JetGetDatabaseInfo(s, d, out, 4, 12), 0);
        assert_eq!(n, 289);
        let mut list = null_mut();
        assert_eq!(JetGetInstanceInfoW(&mut n, &mut list), 0);
        let entry = (0..n as usize)
            .map(|i| list.cast::<[usize; 6]>().add(i).read_unaligned())
            .find(|a| a[0] == db.inst)
            .unwrap();
        assert_eq!(read_wide_z(entry[1] as *const u16, 64), "Attachment");
        assert_eq!(entry[2], 1);
        assert_eq!(JetDetachDatabase2(s, file, 0), -1202);
        assert_eq!(JetCloseDatabase(s, d, 0), 0);
        assert_eq!(JetDetachDatabase2(s, file, 1), -1219);
        assert_eq!(JetDetachDatabase2W(s, to_wide_z("test.edb").as_ptr(), 0), 0);
        assert_eq!(JetGetDatabaseFileInfoA(file, out, 4, 15), 0);
        assert_eq!(n, 0);
        let mut new_db = 55;
        assert_eq!(
            JetOpenDatabase(s, file, null(), &mut new_db, 0),
            JET_errDatabaseNotFound
        );
        assert_eq!(new_db, 55);
        assert_eq!(JetSetDatabaseSize(s, file, 300, &mut n), 0);
        assert_eq!(n, 300);
        assert_eq!(JetAttachDatabase(s, file, 1), 0);
        assert_eq!(JetOpenDatabase(s, file, null(), &mut new_db, 0), 1813);
        let mut reopened = 0;
        assert_eq!(
            JetOpenTable(s, new_db, b"Events\0".as_ptr(), null(), 0, 0, &mut reopened),
            0
        );
        assert_eq!(db.value_at(reopened, val), 74);
        assert_eq!(JetPrepareUpdate(s, reopened, 0), JET_errPermissionDenied);
        assert_eq!(JetDeleteTable(s, new_db, b"Events\0".as_ptr()), -1304);
        drop(db);
        let copied = (entry[3] as *const *const u16).read_unaligned();
        assert_eq!(read_wide_z(copied, 64), "test.edb");
        assert_eq!(JetFreeBuffer(list), 0);
        assert_eq!(JetFreeBuffer(list), JET_errInvalidParameter);
        assert_eq!(JetFreeBuffer(out), JET_errInvalidParameter);
    }
}

#[test]
fn temporary_tables_and_intersections_have_real_cursor_lifetimes() {
    unsafe {
        let db = Db::open(b"Temp\0");
        let (s, t) = (db.sid, db.tid);
        let mut def: JET_COLUMNDEF = std::mem::zeroed();
        def.cbStruct = 28;
        def.coltyp = 4;
        def.cbMax = 4;
        def.grbit = 0xc1;
        let (mut temp, mut id) = (0, 0);
        assert_eq!(
            JetOpenTempTable2(s, &def, 1, 0, 64, &mut temp, &mut id),
            -1113
        );
        assert_eq!((temp, id), (0, 0));
        assert_eq!(
            JetOpenTempTable3(s, &def, 1, null(), 47, &mut temp, &mut id),
            0
        );
        for n in [2i32, 9, -1] {
            assert_eq!(JetPrepareUpdate(s, temp, 0), 0);
            assert_eq!(
                JetSetColumn(s, temp, id, (&n as *const i32).cast(), 4, 0, null()),
                0
            );
            assert_eq!(JetUpdate(s, temp, null_mut(), 0, null_mut()), 0);
        }
        let mut dup = 0;
        assert_eq!(JetDupCursor(s, temp, &mut dup, 0), 0);
        assert_eq!(JetCloseTable(s, temp), 0);
        assert_eq!(db.value_at(dup, id), 9);
        assert_eq!(JetMove(s, dup, 1, 0), 0);
        assert_eq!(db.value_at(dup, id), 2);
        assert_eq!(JetCloseTable(s, dup), 0);
        assert!(esent_state().lock().unwrap().sessions[&s]
            .temporary
            .is_empty());
        let a = db.add(b"A\0", 4, 1, 4);
        let b = db.add(b"B\0", 4, 1, 4);
        for (x, y) in [(3, 8), (1, 8), (3, 5), (3, 8)] {
            assert_eq!(JetPrepareUpdate(s, t, 0), 0);
            db.set(a, x);
            db.set(b, y);
            db.finish();
        }
        assert_eq!(
            JetCreateIndex(s, t, b"First\0".as_ptr(), 0, b"+A\0\0".as_ptr(), 4, 80),
            0
        );
        assert_eq!(
            JetCreateIndex(s, t, b"Last\0".as_ptr(), 0, b"+B\0\0".as_ptr(), 4, 80),
            0
        );
        assert_eq!(JetDupCursor(s, t, &mut dup, 0), 0);
        assert_eq!(JetSetCurrentIndex(s, t, b"First\0".as_ptr()), 0);
        assert_eq!(JetSetCurrentIndex(s, dup, b"Last\0".as_ptr()), 0);
        for (handle, n) in [(t, 3i32), (dup, 8)] {
            assert_eq!(JetMakeKey(s, handle, (&n as *const i32).cast(), 4, 1), 0);
            assert_eq!(JetSeek(s, handle, 33), 0);
        }
        let mut ranges = [[24usize, t, 1], [24, t, 1]];
        let mut list = [24usize, 77, 88];
        assert_eq!(
            JetIntersectIndexes(s, ranges.as_ptr().cast(), 2, list.as_mut_ptr().cast(), 0),
            JET_errInvalidParameter
        );
        assert_eq!(list, [24, 77, 88]);
        ranges[1][1] = dup;
        assert_eq!(
            JetIntersectIndexes(s, ranges.as_ptr().cast(), 2, list.as_mut_ptr().cast(), 0),
            0
        );
        assert_eq!(list[2] as u32, 2);
        let bookmark = (list[2] >> 32) as u32;
        let result = list[1];
        for row in [1u32, 4] {
            let mut key = [0u8; 4];
            assert_eq!(
                JetRetrieveColumn(
                    s,
                    result,
                    bookmark,
                    key.as_mut_ptr().cast(),
                    4,
                    null_mut(),
                    0,
                    null_mut()
                ),
                0
            );
            assert_eq!(u32::from_be_bytes(key), row);
            assert_eq!(
                JetMove(s, result, 1, 0),
                if row == 1 { 0 } else { JET_errNoCurrentRecord }
            );
        }
        assert_eq!(JetPrepareUpdate(s, result, 0), JET_errPermissionDenied);
        assert_eq!(JetCloseTable(s, result), 0);
        let mut info = [0usize; 11];
        assert_eq!(JetBeginTransaction(s), 0);
        assert_eq!(
            JetGetTableIndexInfo(s, t, null(), info.as_mut_ptr().cast(), 88, 1),
            0
        );
        assert_eq!(info[2] as u32, 2);
        assert_eq!(
            JetGetObjectInfo(s, db.db, 1, null(), null(), info.as_mut_ptr().cast(), 56, 2),
            0
        );
        assert_eq!(info[2] as u32, 1);
        assert_eq!(JetRollback(s, 0), 0);
        assert_eq!(JetCloseTable(s, info[1]), JET_errInvalidTableId);
        assert!(esent_state().lock().unwrap().sessions[&s]
            .temporary
            .is_empty());
    }
}
