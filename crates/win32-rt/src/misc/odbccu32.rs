//! ODBC cursor library export table. The statements and their descriptors
//! are owned by odbc32, so each public forward must use the same entry point.
//!
//! Forward names and ordinals adapted from Wine 12.0-rc2,
//! dlls/odbccu32/odbccu32.spec. Copyright 1993-2026 the Wine project authors.
//! LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md.
//!
//! Wine declares #6 ReleaseCLStmtResources as an untyped stub. Its own
//! exception thunk belongs there. The ODBC32 #6 SQLColAttributes entry
//! has an unrelated seven-argument signature.

pub use super::odbc32::{
    SQLBindCol, SQLBindParameter, SQLBulkOperations, SQLCancel, SQLCloseCursor, SQLEndTran,
    SQLExecDirect, SQLExecute, SQLExtendedFetch, SQLFetch, SQLFetchScroll, SQLFreeHandle,
    SQLFreeStmt, SQLGetData, SQLGetDescField, SQLGetDescRec, SQLGetInfo, SQLGetStmtAttr,
    SQLGetStmtOption, SQLMoreResults, SQLNativeSql, SQLNumParams, SQLParamData, SQLParamOptions,
    SQLPrepare, SQLPutData, SQLRowCount, SQLSetConnectAttr, SQLSetConnectOption, SQLSetDescField,
    SQLSetDescRec, SQLSetPos, SQLSetScrollOptions, SQLSetStmtAttr, SQLSetStmtOption, SQLTransact,
};
// @exports SQLBindCol SQLCancel SQLExecDirect SQLExecute SQLFetch SQLFreeStmt SQLPrepare
// @exports SQLRowCount SQLTransact SQLCloseCursor SQLEndTran SQLFetchScroll SQLFreeHandle
// @exports SQLGetDescField SQLGetDescRec SQLGetStmtAttr SQLSetConnectAttr SQLGetData SQLGetInfo
// @exports SQLGetStmtOption SQLParamData SQLPutData SQLSetConnectOption SQLSetStmtOption
// @exports SQLExtendedFetch SQLMoreResults SQLNativeSql SQLNumParams SQLParamOptions SQLSetPos
// @exports SQLSetScrollOptions SQLBindParameter SQLSetDescField SQLSetDescRec SQLSetStmtAttr
// @exports SQLBulkOperations

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (4, "SQLBindCol"),
    (5, "SQLCancel"),
    (11, "SQLExecDirect"),
    (12, "SQLExecute"),
    (13, "SQLFetch"),
    (16, "SQLFreeStmt"),
    (19, "SQLPrepare"),
    (20, "SQLRowCount"),
    (23, "SQLTransact"),
    (26, "SQLCloseCursor"),
    (29, "SQLEndTran"),
    (30, "SQLFetchScroll"),
    (31, "SQLFreeHandle"),
    (33, "SQLGetDescField"),
    (34, "SQLGetDescRec"),
    (38, "SQLGetStmtAttr"),
    (39, "SQLSetConnectAttr"),
    (43, "SQLGetData"),
    (45, "SQLGetInfo"),
    (46, "SQLGetStmtOption"),
    (48, "SQLParamData"),
    (49, "SQLPutData"),
    (50, "SQLSetConnectOption"),
    (51, "SQLSetStmtOption"),
    (59, "SQLExtendedFetch"),
    (61, "SQLMoreResults"),
    (62, "SQLNativeSql"),
    (63, "SQLNumParams"),
    (64, "SQLParamOptions"),
    (68, "SQLSetPos"),
    (69, "SQLSetScrollOptions"),
    (72, "SQLBindParameter"),
    (73, "SQLSetDescField"),
    (74, "SQLSetDescRec"),
    (76, "SQLSetStmtAttr"),
    (78, "SQLBulkOperations"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::odbc32;

    #[test]
    fn cursor_library_exposes_only_its_own_verified_ordinals() {
        let dll = "odbccu32.dll";
        let table = crate::find_builtin(dll).expect("registered ODBC cursor library");
        assert_eq!(table.name, dll);
        assert_eq!(table.exports.len(), ORDINALS.len() + 1);
        for &(slot, name) in ORDINALS {
            let target = crate::lookup("odbc32.dll", name).expect(name);
            assert_eq!(crate::lookup(dll, name), Some(target), "{name}");
            assert_eq!(crate::lookup_ordinal(dll, slot), Some(target), "#{slot}");
        }
        let release = crate::lookup(dll, "ReleaseCLStmtResources").unwrap();
        assert_eq!(crate::lookup_ordinal(dll, 6), Some(release));
        assert!(crate::is_wine_stub(release));
        assert_ne!(crate::lookup_ordinal("odbc32.dll", 6).unwrap(), release);
        assert!(crate::lookup_ordinal(dll, 24).is_none());
        for name in [
            "ReleaseCLStmtResourcesW",
            "SQLColAttributes",
            "SQLAllocHandle",
            "SQLExecDirectW",
        ] {
            assert!(crate::lookup(dll, name).is_none(), "{name}");
        }
    }

    #[test]
    fn cursor_library_shares_the_driver_manager_statement() {
        unsafe {
            odbc32::tests::with_memory_database(|_, stmt| {
                let addr = crate::lookup_ordinal("odbccu32.dll", 11).unwrap();
                let execute: unsafe extern "win64" fn(odbc32::SQLHANDLE, *const u8, i32) -> i16 =
                    std::mem::transmute(addr);
                assert_eq!(
                    execute(stmt, c"SELECT 42".as_ptr().cast(), odbc32::SQL_NTS),
                    odbc32::SQL_SUCCESS
                );
                assert_eq!(SQLFetch(stmt), odbc32::SQL_SUCCESS);
                assert_eq!(odbc32::tests::field(stmt, 1), "42");
                assert_eq!(SQLFetch(stmt), odbc32::SQL_NO_DATA);
                assert_eq!(SQLCloseCursor(stmt), odbc32::SQL_SUCCESS);
                assert_eq!(SQLFetch(std::ptr::null_mut()), odbc32::SQL_INVALID_HANDLE);
            });
        }
    }
}
