/* Descriptor ownership, metadata and two-row unaligned fetch using cursor-library ordinals. */
#undef _WIN32_WINNT
#include "check.h"
#include <sql.h>
#include <sqlext.h>

#define API(dll, name)                                                 \
    __typeof__(&name) api_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(api_##name)
#define SLOT(name, slot) \
    API(cl, name);       \
    CHECK((void *)api_##name == (void *)GetProcAddress(cl, MAKEINTRESOURCEA(slot)))
_Static_assert(sizeof(SQLLEN) == 8 && sizeof(SQLINTEGER) == 4 && sizeof(SQLSMALLINT) == 2, "Win64 ABI");

int main(void) {
    HMODULE dm = LoadLibraryW(L"odbc32.dll");
    HMODULE cl = LoadLibraryW(L"odbccu32.dll");
    CHECK(dm && cl);
    API(dm, SQLAllocHandle);
    API(dm, SQLSetEnvAttr);
    API(dm, SQLDriverConnectA);
    API(dm, SQLDisconnect);
    API(dm, SQLGetDiagRecA);
    API(dm, SQLCopyDesc);
    SLOT(SQLExecDirect, 11);
    SLOT(SQLExecute, 12);
    SLOT(SQLFetch, 13);
    SLOT(SQLPrepare, 19);
    SLOT(SQLFreeHandle, 31);
    SLOT(SQLGetDescField, 33);
    SLOT(SQLGetDescRec, 34);
    SLOT(SQLGetStmtAttr, 38);
    SLOT(SQLBindParameter, 72);
    SLOT(SQLSetDescField, 73);
    SLOT(SQLSetDescRec, 74);
    SLOT(SQLSetStmtAttr, 76);
    SQLHENV env = NULL;
    SQLHDBC conn = NULL;
    SQLHSTMT stmt = NULL;
    SQLCHAR db[] = "Driver={SQLite3 ODBC Driver};Database=:memory:;";
    CHECK(api_SQLAllocHandle(SQL_HANDLE_ENV, NULL, &env) == SQL_SUCCESS);
    CHECK(api_SQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, (SQLPOINTER)SQL_OV_ODBC3, 0) == SQL_SUCCESS);
    CHECK(api_SQLAllocHandle(SQL_HANDLE_DBC, env, &conn) == SQL_SUCCESS);
    CHECK(api_SQLDriverConnectA(conn, NULL, db, SQL_NTS, NULL, 0, NULL, SQL_DRIVER_NOPROMPT) == SQL_SUCCESS);
    CHECK(api_SQLAllocHandle(SQL_HANDLE_STMT, conn, &stmt) == SQL_SUCCESS);

    SQLHDESC d[4] = {0}, copy = NULL;
    const SQLINTEGER kinds[] = {SQL_ATTR_APP_ROW_DESC, SQL_ATTR_APP_PARAM_DESC, SQL_ATTR_IMP_ROW_DESC,
                                SQL_ATTR_IMP_PARAM_DESC};
    SQLSMALLINT val = 0;
    SQLINTEGER n = 0;
    SQLCHAR state[6];
    for (int i = 0; i != 4; i++) {
        CHECK(api_SQLGetStmtAttr(stmt, kinds[i], d + i, 0, &n) == SQL_SUCCESS && n == 8 && d[i]);
        for (int j = 0; j < i; j++)
            CHECK(d[j] != d[i]);
        CHECK(api_SQLGetDescField(d[i], 0, SQL_DESC_ALLOC_TYPE, &val, 0, NULL) == SQL_SUCCESS &&
              val == SQL_DESC_ALLOC_AUTO);
        CHECK(api_SQLFreeHandle(SQL_HANDLE_DESC, d[i]) == SQL_ERROR);
        CHECK(api_SQLGetDiagRecA(SQL_HANDLE_DESC, d[i], 1, state, NULL, NULL, 0, NULL) == SQL_SUCCESS &&
              !memcmp(state, "HY017", 6));
    }
    CHECK(api_SQLSetDescField(d[2], 0, SQL_DESC_COUNT, NULL, 0) == SQL_ERROR);
    CHECK(api_SQLGetDiagRecA(SQL_HANDLE_DESC, d[2], 1, state, NULL, NULL, 0, NULL) == SQL_SUCCESS &&
          !memcmp(state, "HY016", 6));

    CHECK(api_SQLExecDirect(stmt, (SQLCHAR *)"CREATE TABLE m(id INTEGER)", SQL_NTS) == SQL_SUCCESS);
    CHECK(api_SQLExecDirect(stmt, (SQLCHAR *)"INSERT INTO m VALUES (11),(23),(31)", SQL_NTS) == SQL_SUCCESS);
    CHECK(api_SQLPrepare(stmt, (SQLCHAR *)"SELECT id AS col FROM m WHERE id >= ? ORDER BY id", SQL_NTS) ==
          SQL_SUCCESS);
    SQLSMALLINT chars = 0, precision = 0;
    SQLCHAR name[5] = {0};
    SQLLEN octets = -1;
    CHECK(api_SQLGetDescRec(d[2], 1, name, 5, &chars, &val, NULL, &octets, &precision, NULL, NULL) ==
          SQL_SUCCESS);
    CHECK(chars == 3 && !memcmp(name, "col", 4) && val == SQL_INTEGER && octets == 4 && precision == 10);

    SQLINTEGER param = 15;
    SQLLEN bytes = 4;
    SQLPOINTER observed = NULL;
    CHECK(api_SQLBindParameter(stmt, 1, SQL_PARAM_INPUT, SQL_C_LONG, SQL_INTEGER, 10, 0, &param, 4, &bytes) ==
          SQL_SUCCESS);
    CHECK(api_SQLGetDescField(d[1], 1, SQL_DESC_DATA_PTR, &observed, 0, NULL) == SQL_SUCCESS &&
          observed == &param);
    CHECK(api_SQLGetDescField(d[3], 1, SQL_DESC_TYPE, &val, 0, NULL) == SQL_SUCCESS && val == SQL_INTEGER);
    CHECK(api_SQLExecute(stmt) == SQL_SUCCESS);

    BYTE data[10], lengths[18];
    memset(data, 0x55, sizeof data);
    memset(lengths, 0x55, sizeof lengths);
    SQLULEN count = 0;
    SQLUSMALLINT status[2] = {99, 99};
    CHECK(api_SQLSetDescRec(d[0], 1, SQL_C_LONG, 0, 4, 10, 0, data + 1, (SQLLEN *)(lengths + 1), NULL) ==
          SQL_SUCCESS);
    CHECK(api_SQLSetDescField(d[0], 0, SQL_DESC_ARRAY_SIZE, (SQLPOINTER)2, 0) == SQL_SUCCESS);
    CHECK(api_SQLSetDescField(d[2], 0, SQL_DESC_ROWS_PROCESSED_PTR, &count, 0) == SQL_SUCCESS);
    CHECK(api_SQLSetStmtAttr(stmt, SQL_ATTR_ROW_STATUS_PTR, status, 0) == SQL_SUCCESS);
    CHECK(api_SQLGetDescField(d[2], 0, SQL_DESC_ARRAY_STATUS_PTR, &observed, 0, NULL) == SQL_SUCCESS &&
          observed == status);
    CHECK(api_SQLAllocHandle(SQL_HANDLE_DESC, conn, &copy) == SQL_SUCCESS);
    CHECK(api_SQLCopyDesc(d[0], copy) == SQL_SUCCESS);
    CHECK(api_SQLGetDescField(copy, 0, SQL_DESC_ALLOC_TYPE, &val, 0, NULL) == SQL_SUCCESS &&
          val == SQL_DESC_ALLOC_USER);
    CHECK(api_SQLSetStmtAttr(stmt, SQL_ATTR_APP_ROW_DESC, copy, 0) == SQL_SUCCESS);
    CHECK(api_SQLFetch(stmt) == SQL_SUCCESS && count == 2 && status[0] == SQL_ROW_SUCCESS &&
          status[1] == SQL_ROW_SUCCESS);
    SQLINTEGER rows[2];
    SQLLEN lens[2];
    memcpy(rows, data + 1, 8);
    memcpy(lens, lengths + 1, 16);
    CHECK(rows[0] == 23 && rows[1] == 31 && lens[0] == 4 && lens[1] == 4);
    CHECK(data[0] == 0x55 && data[9] == 0x55 && lengths[0] == 0x55 && lengths[17] == 0x55);
    CHECK(api_SQLFreeHandle(SQL_HANDLE_DESC, copy) == SQL_SUCCESS);
    CHECK(api_SQLGetStmtAttr(stmt, SQL_ATTR_APP_ROW_DESC, &observed, 0, NULL) == SQL_SUCCESS &&
          observed == d[0]);
    CHECK(api_SQLFreeHandle(SQL_HANDLE_STMT, stmt) == SQL_SUCCESS);
    CHECK(api_SQLGetDescField(d[0], 0, SQL_DESC_COUNT, &val, 0, NULL) == SQL_INVALID_HANDLE);
    CHECK(api_SQLDisconnect(conn) == SQL_SUCCESS);
    CHECK(api_SQLFreeHandle(SQL_HANDLE_DBC, conn) == SQL_SUCCESS);
    CHECK(api_SQLFreeHandle(SQL_HANDLE_ENV, env) == SQL_SUCCESS);
    puts("PASS odbc_descriptors");
    return 0;
}
