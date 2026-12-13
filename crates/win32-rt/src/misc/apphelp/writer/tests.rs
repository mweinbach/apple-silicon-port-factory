use super::*;
use crate::teb::last_error;
use std::ptr::{null, null_mut};

fn scratch(name: &str, check: impl FnOnce(&str, &std::path::Path)) {
    let root = std::env::temp_dir().join(format!("sdb-{}-{name}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let tmp = crate::process::get_env("TMP")
        .or_else(|| crate::process::get_env("TEMP"))
        .unwrap_or_else(|| r"C:\Windows\Temp".into());
    let prefix = crate::path::absolute(&tmp);
    let _mount = crate::path::tests::scoped_mount_for_test(&prefix, &root);
    let path = format!("{}{}.sdb", crate::kernel32::file::temp_dir(), name);
    check(&path, &root.join(format!("{name}.sdb")));
    std::fs::remove_dir(&root).unwrap();
}

#[test]
fn indexed_records_survive_close_and_share_the_query_api() {
    scratch("records", |path, local| unsafe {
        let name = to_wide_z(path);
        let writer = SdbCreateDatabase(name.as_ptr(), 0);
        assert!(!writer.is_null(), "create error {}", last_error());
        let mut n = u32::MAX;
        assert_eq!(
            SdbDeclareIndex(writer, TAG_EXE, TAG_SIZE, 1, TRUE, &mut n),
            TRUE
        );
        let mut sentinel = 55;
        assert_eq!(
            SdbDeclareIndex(writer, TAG_EXE, TAG_SIZE, 2, TRUE, &mut sentinel),
            FALSE
        );
        assert_eq!(sentinel, 55);
        assert_eq!(SdbStartIndexing(writer, n), TRUE);
        let database = SdbBeginWriteListTag(writer, TAG_DATABASE);
        let exe = SdbBeginWriteListTag(writer, TAG_EXE);
        assert!(database >= 12 && exe > database);
        assert_eq!(SdbEndWriteListTag(writer, database), FALSE);
        assert_eq!(
            SdbWriteStringTag(writer, TAG_NAME, to_wide_z("Probe").as_ptr()),
            TRUE
        );
        assert_eq!(SdbWriteDWORDTag(writer, TAG_SIZE, 17), TRUE);
        assert_eq!(SdbWriteDWORDTag(writer, TAG_SIZE, 17), FALSE);
        assert_eq!(last_error(), ERROR_ALREADY_EXISTS);
        let data = SdbBeginWriteListTag(writer, TAG_DATA);
        assert_eq!(
            SdbWriteStringTag(writer, TAG_NAME, to_wide_z("value").as_ptr()),
            TRUE
        );
        assert_eq!(SdbWriteDWORDTag(writer, TAG_VALUETYPE, 4), TRUE);
        assert_eq!(SdbWriteDWORDTag(writer, TAG_DATA_DWORD, 0x01020304), TRUE);
        assert_eq!(SdbEndWriteListTag(writer, data), TRUE);
        assert_eq!(SdbEndWriteListTag(writer, exe), TRUE);
        assert_eq!(SdbEndWriteListTag(writer, database), TRUE);
        assert_eq!(SdbCommitIndexes(writer), FALSE);
        assert_eq!(SdbStopIndexing(writer, n), TRUE);
        assert_eq!(SdbCommitIndexes(writer), TRUE);
        assert_eq!(SdbWriteDWORDTag(writer, TAG_SIZE, 6), FALSE);
        assert!(!local.exists());
        SdbCloseDatabaseWrite(writer);
        assert!(local.exists(), "finish error {}", last_error());
        assert_eq!(SdbWriteDWORDTag(writer, TAG_SIZE, 4), FALSE);
        let details = SdbOpenApphelpDetailsDatabase(name.as_ptr());
        assert!(!details.is_null());
        assert_eq!(SdbFindFirstTag(details, 0, TAG_DATABASE), database);
        SdbCloseDatabase(details);
        assert!(SdbOpenApphelpResourceFile(name.as_ptr()).is_null());
        assert_eq!(last_error(), 193);
        let pdb = SdbOpenDatabase(name.as_ptr(), 0);
        assert!(!pdb.is_null());
        let mut flags = 0;
        let idx = SdbGetIndex(pdb, TAG_EXE, TAG_SIZE, &mut flags);
        assert!(idx > data);
        assert_eq!(flags, 1);
        let mut info = [0x55; 42];
        assert_eq!(
            SdbFindFirstDWORDIndexedTag(pdb, TAG_EXE, TAG_SIZE, 18, info.as_mut_ptr().add(1)),
            0
        );
        assert_eq!(info, [0x55; 42]);
        assert_eq!(
            SdbFindFirstDWORDIndexedTag(pdb, TAG_EXE, TAG_SIZE, 17, info.as_mut_ptr().add(1)),
            exe
        );
        assert_eq!(le_u32(&info, 1), Some(idx));
        assert_eq!(le_u32(&info, 5), Some(exe));
        assert_eq!((info[0], info[41]), (0x55, 0x55));
        assert_eq!(
            SdbFindFirstNamedTag(
                pdb,
                database,
                TAG_EXE.into(),
                TAG_NAME.into(),
                to_wide_z("pRoBe").as_ptr()
            ),
            exe
        );

        let mut raw = [0x55; 24];
        let output = raw.as_mut_ptr().add(1);
        let size = output.add(4).cast::<u32>();
        let kind = output.add(8).cast::<u32>();
        let id = output.add(12).cast::<u32>();
        size.write_unaligned(3);
        let key = to_wide_z("Value");
        assert_eq!(
            SdbQueryDataExTagID(pdb, exe, key.as_ptr(), kind, output, size, id),
            ERROR_INSUFFICIENT_BUFFER
        );
        assert_eq!(size.read_unaligned(), 4);
        assert_eq!(&raw[0..5], &[0x55; 5]);
        assert_eq!(kind.read_unaligned(), 0x55555555);
        assert_eq!(
            SdbQueryDataExTagID(pdb, exe, key.as_ptr(), kind, output, size, id),
            0
        );
        assert_eq!((kind.read_unaligned(), id.read_unaligned()), (4, data));
        assert_eq!(&raw[0..5], &[0x55, 4, 3, 2, 1]);
        let hsdb = SdbInitDatabase(HID_DATABASE_FULLPATH | HID_DOS_PATHS, name.as_ptr());
        assert!(!hsdb.is_null());
        let mut owned_pdb = NULL;
        assert_eq!(SdbGetTagIDFromTagRef(hsdb, exe, &mut owned_pdb, id), TRUE);
        assert_eq!(id.read_unaligned(), exe);
        assert_ne!(owned_pdb, pdb);
        assert_eq!(SdbTagIDToTagRef(hsdb, pdb, data, id), FALSE);
        assert_eq!(SdbTagIDToTagRef(hsdb, owned_pdb, data + 1, id), FALSE);
        assert_eq!(id.read_unaligned(), exe);
        assert_eq!(SdbTagIDToTagRef(hsdb, owned_pdb, data, id), TRUE);
        assert_eq!(id.read_unaligned(), data);
        assert_eq!(SdbQueryData(hsdb, exe, null(), kind, output, size), 0);
        assert_eq!(SdbQueryDataEx(hsdb, exe, null(), kind, output, size, id), 0);
        assert_eq!(
            SdbQueryDataEx(hsdb, exe | 0x10000000, null(), kind, output, size, id),
            ERROR_NOT_FOUND
        );
        SdbReleaseDatabase(hsdb);
        assert_eq!(
            SdbQueryData(hsdb, exe, null(), kind, output, size),
            ERROR_INVALID_PARAMETER
        );
        SdbCloseDatabase(pdb);

        let mut attrs = null_mut();
        assert_eq!(
            SdbGetFileAttributes(name.as_ptr(), &mut attrs, &mut n),
            TRUE
        );
        assert!(n >= 1);
        assert_eq!(attrs.cast::<u16>().read_unaligned(), TAG_SIZE);
        assert_eq!(
            attrs.add(8).cast::<u64>().read_unaligned(),
            local.metadata().unwrap().len()
        );
        assert_eq!(SdbFreeFileAttributes(attrs.add(16)), FALSE);
        assert_eq!(SdbFreeFileAttributes(attrs), TRUE);
        assert_eq!(SdbFreeFileAttributes(attrs), FALSE);
        std::fs::remove_file(local).unwrap();
    });
}

#[test]
fn rejected_inputs_leave_the_destination_and_caller_state_alone() {
    scratch("broken", |path, local| unsafe {
        let name = to_wide_z(path);
        assert!(SdbCreateDatabase(to_wide_z(r"C:\outside.sdb").as_ptr(), 0).is_null());
        let w = SdbCreateDatabase(name.as_ptr(), 0);
        assert!(!w.is_null());
        assert_eq!(SdbWriteDWORDTag(w, TAG_NAME, 12), FALSE);
        assert_eq!(SdbWriteStringRefTag(w, TAG_NAME, 6), FALSE);
        assert_ne!(SdbBeginWriteListTag(w, TAG_EXE), 0);
        SdbCloseDatabaseWrite(w);
        assert_eq!(last_error(), ERROR_INVALID_DATA);
        assert!(!local.exists());
        let mut attrs = 12usize as *mut u8;
        let mut count = 123;
        assert_eq!(
            SdbGetFileAttributes(name.as_ptr(), &mut attrs, &mut count),
            FALSE
        );
        assert_eq!((attrs as usize, count), (12, 123));
        std::fs::write(local, b"retained").unwrap();
        assert!(SdbCreateDatabase(name.as_ptr(), 0).is_null());
        assert_eq!(last_error(), ERROR_FILE_EXISTS);
        assert_eq!(std::fs::read(local).unwrap(), b"retained");
        std::fs::remove_file(local).unwrap();
    });
}

#[test]
fn byte_direct_string_and_multi_match_indexes_roundtrip() {
    const TAG_CUSTOM_BYTE: u16 = TAG_TYPE_BYTE | 1;
    const TAG_CUSTOM_STR: u16 = TAG_TYPE_STRING | 1;
    scratch("multi", |path, local| unsafe {
        let name = to_wide_z(path);
        let w = SdbCreateDatabase(name.as_ptr(), 0);
        assert!(!w.is_null(), "create error {}", last_error());
        let mut dw_idx = u32::MAX;
        let mut str_idx = u32::MAX;
        assert_eq!(SdbDeclareIndex(w, TAG_EXE, TAG_SIZE, 4, FALSE, &mut dw_idx), TRUE);
        assert_eq!(SdbDeclareIndex(w, TAG_EXE, TAG_NAME, 4, FALSE, &mut str_idx), TRUE);
        assert_eq!(SdbStartIndexing(w, dw_idx), TRUE);
        assert_eq!(SdbStartIndexing(w, str_idx), TRUE);

        assert_eq!(SdbWriteBYTETag(w, TAG_NAME, 1), FALSE);
        assert_eq!(SdbWriteStringTagDirect(w, TAG_NAME, to_wide_z("x").as_ptr()), FALSE);
        assert_eq!(
            SdbWriteStringTagDirect(w, TAG_STRINGTABLE_ITEM, to_wide_z("x").as_ptr()),
            FALSE
        );
        assert_eq!(SdbWriteStringTagDirect(w, TAG_CUSTOM_STR, null()), FALSE);

        let db = SdbBeginWriteListTag(w, TAG_DATABASE);
        assert_eq!(SdbWriteBYTETag(w, TAG_CUSTOM_BYTE, 0xA7), TRUE);
        assert_eq!(
            SdbWriteStringTagDirect(w, TAG_CUSTOM_STR, to_wide_z("DirectInline").as_ptr()),
            TRUE
        );

        let exe1 = SdbBeginWriteListTag(w, TAG_EXE);
        assert_eq!(
            SdbWriteStringTag(w, TAG_NAME, to_wide_z("LongPrefix_Alpha.exe").as_ptr()),
            TRUE
        );
        assert_eq!(SdbWriteDWORDTag(w, TAG_SIZE, 42), TRUE);
        assert_eq!(SdbEndWriteListTag(w, exe1), TRUE);

        // Same 8-char index key ("LONGPREF") as Alpha, different full string.
        let exe_other = SdbBeginWriteListTag(w, TAG_EXE);
        assert_eq!(
            SdbWriteStringTag(w, TAG_NAME, to_wide_z("LongPrefix_Beta.exe").as_ptr()),
            TRUE
        );
        assert_eq!(SdbWriteDWORDTag(w, TAG_SIZE, 99), TRUE);
        assert_eq!(SdbEndWriteListTag(w, exe_other), TRUE);

        let exe2 = SdbBeginWriteListTag(w, TAG_EXE);
        assert_eq!(
            SdbWriteStringTag(w, TAG_NAME, to_wide_z("longprefix_alpha.exe").as_ptr()),
            TRUE
        );
        assert_eq!(SdbWriteDWORDTag(w, TAG_SIZE, 42), TRUE);
        assert_eq!(SdbEndWriteListTag(w, exe2), TRUE);

        assert_eq!(SdbEndWriteListTag(w, db), TRUE);
        assert_eq!(SdbStopIndexing(w, dw_idx), TRUE);
        assert_eq!(SdbStopIndexing(w, str_idx), TRUE);
        assert_eq!(SdbCommitIndexes(w), TRUE);
        SdbCloseDatabaseWrite(w);

        let pdb = SdbOpenDatabase(name.as_ptr(), 0);
        assert!(!pdb.is_null());
        let byte_id = SdbFindFirstTag(pdb, db, TAG_CUSTOM_BYTE);
        assert_eq!(SdbReadBYTETag(pdb, byte_id, 0), 0xA7);
        let direct_id = SdbFindFirstTag(pdb, db, TAG_CUSTOM_STR);
        let mut sbuf = [0u16; 32];
        assert_eq!(SdbReadStringTag(pdb, direct_id, sbuf.as_mut_ptr(), 32), TRUE);
        assert_eq!(crate::strings::read_wide_z(sbuf.as_ptr(), 32), "DirectInline");

        // Multi-match DWORD index search on unaligned FIND_INFO buffer.
        let mut dw_info = [0xCCu8; 42];
        let dw_ptr = dw_info.as_mut_ptr().add(1);
        assert_eq!(SdbFindFirstDWORDIndexedTag(pdb, TAG_EXE, TAG_SIZE, 42, dw_ptr), exe1);
        assert_eq!(SdbFindNextDWORDIndexedTag(pdb, dw_ptr), exe2);
        assert_eq!(SdbFindNextDWORDIndexedTag(pdb, dw_ptr), TAGID_NULL);
        assert_eq!((dw_info[0], dw_info[41]), (0xCC, 0xCC));

        // Multi-match string index search with 8-char hash collision & unaligned query.
        let mut raw_q = vec![0x77u8];
        for u in to_wide_z("LONGPREFIX_ALPHA.EXE") {
            raw_q.extend_from_slice(&u.to_le_bytes());
        }
        let q_ptr = raw_q.as_ptr().add(1).cast::<u16>();
        let mut str_info = [0xDDu8; 42];
        let str_ptr = str_info.as_mut_ptr().add(1);
        assert_eq!(
            SdbFindFirstStringIndexedTag(pdb, TAG_EXE, TAG_NAME, q_ptr, str_ptr),
            exe1
        );
        assert_eq!(SdbFindNextStringIndexedTag(pdb, str_ptr), exe2);
        assert_eq!(SdbFindNextStringIndexedTag(pdb, str_ptr), TAGID_NULL);
        assert_eq!((str_info[0], str_info[41]), (0xDD, 0xDD));

        // Non-ASCII query and invalid handle/info fail cleanly.
        let mut miss = [0xEEu8; 42];
        assert_eq!(
            SdbFindFirstStringIndexedTag(
                pdb,
                TAG_EXE,
                TAG_NAME,
                to_wide_z("caf\u{00e9}.exe").as_ptr(),
                miss.as_mut_ptr().add(1)
            ),
            TAGID_NULL
        );
        assert_eq!(miss, [0xEEu8; 42]);
        assert_eq!(SdbFindNextDWORDIndexedTag(NULL, dw_ptr), TAGID_NULL);
        assert_eq!(SdbFindNextStringIndexedTag(NULL, str_ptr), TAGID_NULL);

        SdbCloseDatabase(pdb);
        std::fs::remove_file(local).unwrap();
    });
}
