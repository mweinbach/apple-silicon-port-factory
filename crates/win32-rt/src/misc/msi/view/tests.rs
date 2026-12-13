// SPDX-License-Identifier: LGPL-2.1-or-later
// MSI SQL behavior and negative controls informed by Wine 12.0-rc2
// dlls/msi/tests/db.c, copyright Mike McCormack and CodeWeavers.

use super::*;
use std::ptr::null_mut;

struct Handle(MSIHANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            assert_eq!(MsiCloseHandle(self.0), ERROR_SUCCESS);
        }
    }
}

unsafe fn database() -> Handle {
    let mut handle = 0;
    assert_eq!(
        MsiOpenDatabaseW(
            to_wide_z("").as_ptr(),
            MSIDBOPEN_CREATE as LPCWSTR,
            &mut handle
        ),
        ERROR_SUCCESS
    );
    Handle(handle)
}
unsafe fn open(db: &Handle, sql: &str) -> Handle {
    let mut view = 0;
    assert_eq!(
        MsiDatabaseOpenViewW(db.0, to_wide_z(sql).as_ptr(), &mut view),
        0,
        "{sql}"
    );
    Handle(view)
}
unsafe fn run(db: &Handle, sql: &str) -> Handle {
    let view = open(db, sql);
    assert_eq!(MsiViewExecute(view.0, 0), 0, "{sql}");
    view
}
unsafe fn fetch(view: &Handle) -> Handle {
    let mut record = 0;
    assert_eq!(MsiViewFetch(view.0, &mut record), 0);
    Handle(record)
}
unsafe fn text(record: &Handle, i: u32) -> String {
    let mut data = [0u8; 256];
    let mut n = data.len() as u32;
    assert_eq!(
        MsiRecordGetStringA(record.0, i, data.as_mut_ptr(), &mut n),
        0
    );
    String::from_utf8(data[..n as usize].to_vec()).unwrap()
}
unsafe fn set(record: &Handle, i: u32, value: &str) {
    assert_eq!(
        MsiRecordSetStringW(record.0, i, to_wide_z(value).as_ptr()),
        0
    );
}
unsafe fn exhausted(view: &Handle) {
    let mut out = 0xdead;
    assert_eq!(MsiViewFetch(view.0, &mut out), ERROR_NO_MORE_ITEMS);
    assert_eq!(out, 0);
}
unsafe fn bad(db: &Handle, sql: &str) {
    let mut out = 0x1234;
    assert_eq!(
        MsiDatabaseOpenViewW(db.0, to_wide_z(sql).as_ptr(), &mut out),
        ERROR_BAD_QUERY_SYNTAX,
        "{sql}"
    );
    assert_eq!(out, 0);
}
unsafe fn data() -> Handle {
    let db = database();
    for query in [
        "CREATE TABLE Entry (Section SHORT NOT NULL, Id SHORT NOT NULL, Name CHAR(12), Active SHORT PRIMARY KEY Section,Id)",
        "INSERT INTO Entry VALUES (1,1,'one',NULL)",
        "INSERT INTO Entry VALUES (1,2,'two',1)",
        "INSERT INTO Entry VALUES (2,1,'three',1)"
    ] {run(&db,query);}
    db
}

#[test]
fn malformed_and_unbound_statements_cannot_destroy_rows_or_schema() {
    unsafe {
        let db = data();
        for query in [
            "DELETE FROM Entry WHERE",
            "DELETE FROM Entry WHERE Id=",
            "DELETE FROM Entry WHERE Id=1 OR",
            "DELETE FROM Entry WHERE Id IS SOMETHING",
            "DELETE FROM Entry WHERE Section=1; DROP TABLE Entry",
            "DELETE FROM Entry garbage",
            "DELETE FROM Entry WHERE (Id=1",
            "DELETE FROM Entry WHERE Id=1 AND Bad=2",
            "DROP TABLE Entry ignored",
            "UPDATE Entry SET Active=0 WHERE Id",
            "UPDATE Entry SET Section=2",
            "UPDATE Entry SET Name='unterminated",
            "UPDATE Entry SET Active=1,",
            "UPDATE Entry SET Name='x' Active=1",
            "UPDATE Entry SET Active=1 WHERE Name='one' 1",
            "INSERT INTO Entry VALUES (2, 3)",
            "INSERT INTO Entry (Section,Missing) VALUES (3,1)",
            "CREATE TABLE Entry (Key SHORT PRIMARY KEY Key)",
            "SELECT FROM Entry",
            "SELECT * FROM Entry ORDER BY Bad",
        ] {
            bad(&db, query);
        }
        let sql = "SELECT Name FROM Absent";
        bad(&db, sql);
        let err = Handle(MsiGetLastErrorRecord());
        assert_eq!(MsiRecordGetInteger(err.0, 1), 2228);
        assert_eq!(text(&err, 3), "Absent");
        assert_eq!(text(&err, 4), sql);
        assert_eq!(MsiGetLastErrorRecord(), 0);
        let update = open(&db, "UPDATE Entry SET Name=? WHERE Section=? AND Id=?");
        let params = Handle(MsiCreateRecord(2));
        set(&params, 1, "modified");
        assert_eq!(MsiRecordSetInteger(params.0, 2, 1), 0);
        assert_eq!(MsiViewExecute(update.0, params.0), ERROR_INVALID_PARAMETER);
        for query in [
            "INSERT INTO Entry VALUES (1,1,'duplicate',1)",
            "INSERT INTO Entry VALUES (1,32768,'outside',1)",
            "INSERT INTO Entry VALUES (NULL,9,'missing',1)",
            "UPDATE Entry SET Name='a value longer than twelve'",
        ] {
            let view = open(&db, query);
            assert_eq!(MsiViewExecute(view.0, 0), ERROR_FUNCTION_FAILED, "{query}");
        }
        let check = run(&db, "SELECT Name FROM Entry ORDER BY Section,Id");
        for expected in ["one", "two", "three"] {
            assert_eq!(text(&fetch(&check), 1), expected);
        }
        exhausted(&check);
        assert_eq!(text(&fetch(&check), 1), "one");
    }
}

#[test]
fn projections_joins_distinct_parameter_order_and_logical_precedence() {
    unsafe {
        let db = data();
        run(&db,"CREATE TABLE Labels (Section SHORT NOT NULL, Kind CHAR(8) NOT NULL PRIMARY KEY Section)");
        run(&db, "INSERT INTO Labels VALUES (1,'red')");
        run(&db, "INSERT INTO Labels VALUES (2,'blue')");
        bad(
            &db,
            "SELECT Section FROM Entry,Labels WHERE Entry.Section=Labels.Section",
        );
        let query=open(&db,"SELECT DISTINCT Labels.Kind FROM Entry,Labels WHERE Entry.Section=Labels.Section AND (Active IS NULL OR Id=?) ORDER BY Entry.Section");
        let arg = Handle(MsiCreateRecord(1));
        assert_eq!(MsiRecordSetInteger(arg.0, 1, 1), 0);
        assert_eq!(MsiViewExecute(query.0, arg.0), 0);
        assert_eq!(text(&fetch(&query), 1), "red");
        assert_eq!(text(&fetch(&query), 1), "blue");
        exhausted(&query);
        let q = run(
            &db,
            "SELECT DISTINCT Labels.Kind FROM Entry,Labels WHERE Entry.Section=Labels.Section",
        );
        assert_eq!(text(&fetch(&q), 1), "red");
        assert_eq!(text(&fetch(&q), 1), "blue");
        exhausted(&q);
        let q=run(&db,"SELECT Name, Labels.Section FROM Entry,Labels WHERE Entry.Section=Labels.Section AND Entry.Id=2");
        let record = fetch(&q);
        assert_eq!(text(&record, 1), "two");
        set(&record, 1, "other");
        assert_eq!(MsiViewModify(q.0, MSIMODIFY_UPDATE, record.0), 0);
        assert_eq!(MsiRecordSetInteger(record.0, 2, 2), 0);
        set(&record, 1, "rejected");
        assert_eq!(
            MsiViewModify(q.0, MSIMODIFY_UPDATE, record.0),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(MsiViewModify(q.0, MSIMODIFY_REFRESH, record.0), 0);
        assert_eq!(text(&record, 1), "other");
        assert_eq!(MsiRecordGetInteger(record.0, 2), 1);
        assert_eq!(
            MsiViewModify(q.0, MSIMODIFY_DELETE, record.0),
            ERROR_FUNCTION_FAILED
        );
        let update = open(
            &db,
            "UPDATE Entry SET Active=?, Name=? WHERE Section=? AND Id=?",
        );
        let params = Handle(MsiCreateRecord(4));
        for (i, n) in [(1, 3), (3, 2), (4, 1)] {
            assert_eq!(MsiRecordSetInteger(params.0, i, n), 0);
        }
        set(&params, 2, "last");
        assert_eq!(MsiViewExecute(update.0, params.0), 0);
        let check=run(&db,"SELECT Name FROM Entry WHERE Active IS NULL OR Section=2 AND Active>=3 ORDER BY Section");
        assert_eq!(text(&fetch(&check), 1), "one");
        assert_eq!(text(&fetch(&check), 1), "last");
        exhausted(&check);
        run(
            &db,
            "DELETE FROM Entry WHERE Active IS NOT NULL AND (Id=2 OR Section=2)",
        );
        let check = run(&db, "SELECT Name FROM Entry");
        assert_eq!(text(&fetch(&check), 1), "one");
        exhausted(&check);
    }
}

#[test]
fn modify_uses_composite_identity_and_preserves_unselected_columns() {
    unsafe {
        let db = data();
        let view = run(&db, "SELECT Name,Id,Section FROM Entry ORDER BY Section,Id");
        let separate = run(&db, "SELECT Name,Id,Section FROM Entry ORDER BY Section,Id");
        let first = fetch(&view);
        assert_eq!(MsiRecordGetInteger(first.0, 0), 1);
        let seek = Handle(MsiCreateRecord(3));
        assert_eq!(MsiRecordSetInteger(seek.0, 2, 2), 0);
        assert_eq!(MsiRecordSetInteger(seek.0, 3, 1), 0);
        assert_eq!(MsiViewModify(view.0, MSIMODIFY_SEEK, seek.0), 0);
        assert_eq!(text(&seek, 1), "two");
        set(&seek, 1, "updated");
        assert_eq!(
            MsiViewModify(separate.0, MSIMODIFY_UPDATE, seek.0),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(MsiViewModify(view.0, MSIMODIFY_UPDATE, seek.0), 0);
        let second = fetch(&view);
        assert_eq!(text(&second, 1), "updated");
        let projection = run(&db, "SELECT Name FROM Entry WHERE Section=1 AND Id=2");
        let narrow = fetch(&projection);
        set(&narrow, 1, "new");
        assert_eq!(
            MsiViewModify(projection.0, MSIMODIFY_SEEK, narrow.0),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(MsiViewModify(projection.0, MSIMODIFY_UPDATE, narrow.0), 0);
        assert_eq!(MsiViewModify(view.0, MSIMODIFY_REFRESH, second.0), 0);
        assert_eq!(text(&second, 1), "new");
        assert_eq!(MsiRecordSetInteger(second.0, 2, 1), 0);
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_UPDATE, second.0),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_REPLACE, second.0),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(MsiRecordSetInteger(second.0, 2, 4), 0);
        assert_eq!(MsiViewModify(view.0, MSIMODIFY_REPLACE, second.0), 0);
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_REFRESH, seek.0),
            ERROR_FUNCTION_FAILED
        );
        let check = run(&db, "SELECT Active FROM Entry WHERE Section=1 AND Id=4");
        assert_eq!(MsiRecordGetInteger(fetch(&check).0, 1), 1);
        assert_eq!(MsiViewModify(view.0, MSIMODIFY_DELETE, second.0), 0);
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_DELETE, second.0),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(MsiViewModify(view.0, MSIMODIFY_MERGE, first.0), 0);
        set(&first, 1, "changed");
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_MERGE, first.0),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(MsiViewModify(view.0, MSIMODIFY_ASSIGN, first.0), 0);
        assert_eq!(MsiViewModify(view.0, MSIMODIFY_MERGE, first.0), 0);
        set(&first, 0, "changed cookie");
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_DELETE, first.0),
            ERROR_FUNCTION_FAILED
        );
        let third = fetch(&view);
        assert_eq!(text(&third, 1), "three");
        run(&db, "DELETE FROM Entry WHERE Section=2 AND Id=1");
        run(&db, "INSERT INTO Entry VALUES (2,1,'replacement',0)");
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_DELETE, third.0),
            ERROR_FUNCTION_FAILED
        );
    }
}

#[test]
fn validation_lists_field_errors_and_retries_short_unaligned_names() {
    unsafe {
        let db = data();
        run(&db,"CREATE TABLE _Validation (Table CHAR(32) NOT NULL, Column CHAR(32) NOT NULL, Nullable CHAR(1), MinValue SHORT, MaxValue SHORT, Category CHAR(20), Set CHAR(20), KeyTable CHAR(32), KeyColumn SHORT PRIMARY KEY Table, Column)");
        for sql in [
            "INSERT INTO _Validation (Table,Column,Nullable,MinValue,MaxValue) VALUES ('Entry','Section','N',1,8)",
            "INSERT INTO _Validation (Table,Column,Nullable) VALUES ('Entry','Id','N')",
            "INSERT INTO _Validation (Table,Column,Category) VALUES ('Entry','Name','Identifier')",
            "INSERT INTO _Validation (Table,Column,Set) VALUES ('Entry','Active','0;1')",
        ] { run(&db,sql); }
        let view = run(&db, "SELECT * FROM Entry");
        let record = fetch(&view);
        assert_eq!(MsiViewModify(view.0, MSIMODIFY_VALIDATE, record.0), 0);
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_VALIDATE_NEW, record.0),
            ERROR_INVALID_DATA
        );
        let mut output = [0xcdu8; 34];
        let mut cap = [0xabu8; 6];
        let wide = output.as_mut_ptr().add(1).cast::<u16>();
        let len = cap.as_mut_ptr().add(1).cast::<u32>();
        len.write_unaligned(2);
        assert_eq!(MsiViewGetErrorW(view.0, wide, len), -2);
        assert_eq!(len.read_unaligned(), 7);
        assert_eq!(MsiViewGetErrorW(view.0, wide, null_mut()), -3);
        len.write_unaligned(16);
        assert_eq!(MsiViewGetErrorW(view.0, wide, len), 1);
        assert_eq!(read_wide_z(wide, 16), "Section");
        assert_eq!(
            (output[0], output[33], cap[0], cap[5]),
            (0xcd, 0xcd, 0xab, 0xab)
        );
        assert_eq!(MsiRecordSetInteger(record.0, 1, 9), 0);
        assert_eq!(MsiRecordSetInteger(record.0, 4, 12), 0);
        set(&record, 3, "3bad");
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_VALIDATE_NEW, record.0),
            ERROR_INVALID_DATA
        );
        for (status, name) in [(4, "Section"), (11, "Name"), (6, "Active"), (0, "")] {
            len.write_unaligned(16);
            assert_eq!(MsiViewGetErrorA(view.0, output.as_mut_ptr(), len), status);
            assert_eq!(read_ansi_z(output.as_ptr(), 16), name);
        }
        let partial = Handle(MsiCreateRecord(1));
        assert_eq!(MsiRecordSetInteger(partial.0, 1, 2), 0);
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_VALIDATE_FIELD, partial.0),
            0
        );
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_SEEK, partial.0),
            ERROR_INVALID_DATA
        );
        let check = run(&db, "SELECT Name FROM Entry WHERE Section=9");
        exhausted(&check);
    }
}

#[test]
fn temporary_rows_columns_and_holds_do_not_escape_commit() {
    unsafe {
        let db = data();
        run(
            &db,
            "INSERT INTO Entry VALUES (3,4,'temporary',0) TEMPORARY",
        );
        let view = run(&db, "SELECT * FROM Entry");
        let rec = Handle(MsiCreateRecord(4));
        assert_eq!(MsiRecordSetInteger(rec.0, 1, 3), 0);
        assert_eq!(MsiRecordSetInteger(rec.0, 2, 5), 0);
        set(&rec, 3, "initial");
        assert_eq!(MsiViewModify(view.0, MSIMODIFY_INSERT_TEMPORARY, rec.0), 0);
        set(&rec, 3, "changed");
        assert_eq!(MsiViewModify(view.0, MSIMODIFY_UPDATE, rec.0), 0);
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_INSERT, rec.0),
            ERROR_FUNCTION_FAILED
        );
        run(&db, "ALTER TABLE Entry ADD Scratch SHORT TEMPORARY HOLD");
        run(&db, "UPDATE Entry SET Scratch=20");
        run(&db,"CREATE TABLE Held (Label CHAR(8) TEMPORARY, Id SHORT NOT NULL TEMPORARY PRIMARY KEY Id) HOLD");
        run(&db, "ALTER TABLE Held HOLD");
        run(&db, "ALTER TABLE Held FREE");
        assert_eq!(
            MsiDatabaseIsTablePersistentA(db.0, c"Held".as_ptr().cast()),
            MSICONDITION_FALSE
        );
        let check = run(&db, "SELECT Scratch FROM Entry WHERE Section=3");
        for _ in 0..2 {
            assert_eq!(MsiRecordGetInteger(fetch(&check).0, 1), 20);
        }
        exhausted(&check);
        {
            let st = msi_state().lock().unwrap();
            let Some(MsiObject::Database(data)) = st.handles.get(&db.0) else {
                panic!()
            };
            let data = data.lock().unwrap();
            let bytes = compound::write::package(&data).unwrap();
            let roundtrip = compound::database(&bytes, None).unwrap();
            let legacy = MsiDatabase::deserialize(&data.serialize(), None, true).unwrap();
            for saved in [roundtrip, legacy] {
                assert!(!saved.tables.contains_key("Held"));
                assert_eq!(saved.tables["Entry"].columns.len(), 4);
                assert_eq!(saved.tables["Entry"].rows.len(), 3);
            }
        }
        run(&db, "ALTER TABLE Held FREE");
        bad(&db, "SELECT * FROM Held");
        run(&db, "ALTER TABLE Entry FREE");
        bad(&db, "SELECT Scratch FROM Entry");
        run(&db, "ALTER TABLE Entry ADD Saved CHAR(5)");
        let query = run(
            &db,
            "SELECT Name FROM _Columns WHERE Table='Entry' AND Number=5",
        );
        assert_eq!(text(&fetch(&query), 1), "Saved");
        run(&db, "DROP TABLE Entry");
        exhausted(&run(&db, "SELECT Name FROM _Tables WHERE Name='Entry'"));
        assert_eq!(
            MsiDatabaseIsTablePersistentA(db.0, c"_Columns".as_ptr().cast()),
            MSICONDITION_NONE
        );
    }
}

#[test]
fn parse_msi_sql_rejects_malformed_clause_order_without_panicking() {
    assert!(matches!(
        query::parse("INSERT INTO VALUES (1, 2)"),
        Err(ERROR_BAD_QUERY_SYNTAX)
    ));
    assert!(matches!(
        query::parse("SELECT * FROM T ORDER BY a WHERE b = 1"),
        Err(ERROR_BAD_QUERY_SYNTAX)
    ));
    assert!(matches!(
        query::parse("UPDATE SET a = 1 WHERE b = 2"),
        Err(ERROR_BAD_QUERY_SYNTAX)
    ));
}

#[test]
fn reference_validation_checks_both_directions_and_retains_required_keys() {
    unsafe {
        let db = database();
        for sql in [
            "CREATE TABLE Owner (Id SHORT NOT NULL PRIMARY KEY Id)",
            "CREATE TABLE Member (Name CHAR(8) NOT NULL, GroupId SHORT PRIMARY KEY Name)",
            "CREATE TABLE _Validation (Table CHAR(32) NOT NULL, Column CHAR(32) NOT NULL, Category CHAR(32), KeyTable CHAR(32), KeyColumn SHORT PRIMARY KEY Table,Column)",
            "INSERT INTO _Validation VALUES ('Member','Name','Identifier',NULL,NULL)",
            "INSERT INTO _Validation VALUES ('Member','GroupId',NULL,'Owner',1)",
            "INSERT INTO Owner VALUES (7)",
            "INSERT INTO Member VALUES ('Valid',7)",
        ] {
            run(&db, sql);
        }
        let parents = run(&db, "SELECT * FROM Owner");
        let parent = fetch(&parents);
        let children = run(&db, "SELECT * FROM Member");
        let child = fetch(&children);
        let mut name = [0u8; 32];
        let mut len = name.len() as u32;
        assert_eq!(
            MsiViewModify(parents.0, MSIMODIFY_VALIDATE_DELETE, parent.0),
            ERROR_INVALID_DATA
        );
        assert_eq!(MsiViewGetErrorA(parents.0, name.as_mut_ptr(), &mut len), 2);
        assert_eq!(read_ansi_z(name.as_ptr(), 32), "Id");
        assert_eq!(MsiViewModify(children.0, MSIMODIFY_VALIDATE, child.0), 0);
        assert_eq!(MsiRecordSetInteger(child.0, 2, 9), 0);
        assert_eq!(
            MsiViewModify(children.0, MSIMODIFY_VALIDATE, child.0),
            ERROR_INVALID_DATA
        );
        len = name.len() as u32;
        assert_eq!(MsiViewGetErrorA(children.0, name.as_mut_ptr(), &mut len), 3);
        assert_eq!(read_ansi_z(name.as_ptr(), 32), "GroupId");
        run(
            &db,
            "UPDATE _Validation SET Category='FutureGrammar' WHERE Column='Name'",
        );
        assert_eq!(
            MsiViewModify(children.0, MSIMODIFY_VALIDATE, child.0),
            ERROR_FUNCTION_FAILED
        );
        // Invalid changes remained private to the record.
        assert_eq!(MsiViewModify(children.0, MSIMODIFY_REFRESH, child.0), 0);
        assert_eq!(MsiRecordGetInteger(child.0, 2), 7);
        assert_eq!(MsiViewModify(children.0, MSIMODIFY_DELETE, child.0), 0);
        assert_eq!(
            MsiViewModify(parents.0, MSIMODIFY_VALIDATE_DELETE, parent.0),
            0
        );
        assert_eq!(
            MsiRecordGetInteger(fetch(&run(&db, "SELECT * FROM Owner")).0, 1),
            7
        );
    }
}

#[test]
fn dropped_temporary_column_cannot_alias_its_replacement_or_persist_held_rows() {
    unsafe {
        let db = data();
        run(
            &db,
            "INSERT INTO Entry VALUES (4,1,'transient',1) TEMPORARY",
        );
        run(&db, "ALTER TABLE Entry ADD Removed SHORT TEMPORARY HOLD");
        let old = run(&db, "SELECT Section,Id,Removed FROM Entry");
        let original = fetch(&old);
        run(&db, "ALTER TABLE Entry FREE");
        run(&db, "ALTER TABLE Entry ADD Saved SHORT");
        run(&db, "UPDATE Entry SET Saved=41");
        assert_eq!(MsiRecordSetInteger(original.0, 3, 99), 0);
        assert_eq!(
            MsiViewModify(old.0, MSIMODIFY_UPDATE, original.0),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(
            MsiViewModify(old.0, MSIMODIFY_ASSIGN, original.0),
            ERROR_FUNCTION_FAILED
        );
        exhausted(&old);
        let current = run(&db, "SELECT Saved FROM Entry");
        for _ in 0..4 {
            assert_eq!(MsiRecordGetInteger(fetch(&current).0, 1), 41);
        }
        let state = msi_state().lock().unwrap();
        let Some(MsiObject::Database(db)) = state.handles.get(&db.0) else {
            panic!()
        };
        let data = db.lock().unwrap();
        let output = data.sql.persistent(&data.tables["Entry"]);
        assert_eq!(output.rows.len(), 3);
        assert_eq!(output.columns.last().unwrap().name, "Saved");
    }
}

#[test]
fn new_database_has_no_property_table_until_created_and_session_modes_are_bounded() {
    unsafe {
        let db = database();
        let name = to_wide_z("Property");
        assert_eq!(
            MsiDatabaseIsTablePersistentW(db.0, name.as_ptr()),
            MSICONDITION_NONE
        );
        run(&db,"CREATE TABLE Property (Property CHAR(72) NOT NULL, Value CHAR(0) NOT NULL LOCALIZABLE PRIMARY KEY Property)");
        run(&db, "INSERT INTO Property VALUES ('Course','Session')");
        assert_eq!(
            MsiDatabaseIsTablePersistentW(db.0, name.as_ptr()),
            MSICONDITION_TRUE
        );
        let mut session = 0;
        assert_eq!(
            MsiOpenPackageExW(to_wide_z(&format!("#{}", db.0)).as_ptr(), 1, &mut session),
            0
        );
        let session = Handle(session);
        for mode in [6, 7] {
            assert_eq!(MsiGetMode(session.0, mode), FALSE);
            assert_eq!(MsiSetMode(session.0, mode, TRUE), 0);
            assert_eq!(MsiGetMode(session.0, mode), TRUE);
            assert_eq!(MsiSetMode(session.0, mode, FALSE), 0);
        }
        for mode in [-1, 2, 4, 16, 17, 18, i32::MAX] {
            assert_eq!(MsiSetMode(session.0, mode, TRUE), ERROR_ACCESS_DENIED);
            assert_eq!(MsiGetMode(session.0, mode), FALSE);
        }
    }
}

#[test]
fn direct_property_updates_preserve_fields_and_reinsertion_rejects_stale_records() {
    unsafe {
        let db = database();
        run(&db, "CREATE TABLE Property (Property CHAR(72) NOT NULL, Value CHAR(8) NOT NULL, Extra SHORT PRIMARY KEY Property)");
        run(&db, "INSERT INTO Property VALUES ('Item','before',5)");
        let view = run(
            &db,
            "SELECT Value,Extra FROM Property WHERE Property='Item'",
        );
        let row = fetch(&view);
        let change = |value: &str| {
            MsiSetPropertyW(db.0, to_wide_z("Item").as_ptr(), to_wide_z(value).as_ptr())
        };
        assert_eq!(change("changed"), ERROR_SUCCESS);
        assert_eq!(change("far too long"), ERROR_FUNCTION_FAILED);
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_REFRESH, row.0),
            ERROR_SUCCESS
        );
        assert_eq!(text(&row, 1), "changed");
        assert_eq!(MsiRecordGetInteger(row.0, 2), 5);
        assert_eq!(change(""), ERROR_SUCCESS);
        assert_eq!(change("new"), ERROR_SUCCESS);
        set(&row, 1, "stale");
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_UPDATE, row.0),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(
            MsiViewModify(view.0, MSIMODIFY_REFRESH, row.0),
            ERROR_FUNCTION_FAILED
        );
        assert_eq!(MsiViewExecute(view.0, 0), ERROR_SUCCESS);
        let replacement = fetch(&view);
        assert_eq!(text(&replacement, 1), "new");
        assert_eq!(MsiRecordIsNull(replacement.0, 2), TRUE);
    }
}
