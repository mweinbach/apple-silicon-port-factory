/* Win64 row-oriented input bindings on an isolated in-memory SQLite connection. */
#undef _WIN32_WINNT
#include "check.h"
#include <sql.h>
#include <sqlext.h>

#define API(dll, name)                                                 \
    __typeof__(&name) api_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(api_##name)
#define SET(k, v) CHECK(api_SQLSetStmtAttr(stmt, (k), (SQLPOINTER)(v), 0) == SQL_SUCCESS)
_Static_assert(sizeof(SQLLEN) == 8 && sizeof(SQLULEN) == 8 && sizeof(SQLINTEGER) == 4, "Win64 ABI");

int main(void) {
    HMODULE dm = LoadLibraryW(L"odbc32.dll");
    HMODULE cl = LoadLibraryW(L"odbccu32.dll");
    CHECK(dm && cl);
    API(dm, SQLAllocHandle);
    API(dm, SQLSetEnvAttr);
    API(dm, SQLDriverConnectA);
    API(dm, SQLDisconnect);
    API(dm, SQLGetDiagRecA);
    API(cl, SQLSetStmtAttr);
    API(cl, SQLParamOptions);
    API(cl, SQLBindParameter);
    API(cl, SQLExecDirect);
    API(cl, SQLPrepare);
    API(cl, SQLExecute);
    API(cl, SQLRowCount);
    API(cl, SQLMoreResults);
    API(cl, SQLFetch);
    API(cl, SQLGetData);
    API(cl, SQLFreeHandle);
    CHECK((void *)api_SQLParamOptions == (void *)GetProcAddress(cl, MAKEINTRESOURCEA(64)));
    CHECK((void *)api_SQLBindParameter == (void *)GetProcAddress(cl, MAKEINTRESOURCEA(72)));
    SQLHENV env = NULL;
    SQLHDBC conn = NULL;
    SQLHSTMT stmt = NULL;
    SQLCHAR db[] = "Driver={SQLite3 ODBC Driver};Database=:memory:;";
    CHECK(api_SQLAllocHandle(SQL_HANDLE_ENV, NULL, &env) == SQL_SUCCESS);
    CHECK(api_SQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, (SQLPOINTER)SQL_OV_ODBC3, 0) == SQL_SUCCESS);
    CHECK(api_SQLAllocHandle(SQL_HANDLE_DBC, env, &conn) == SQL_SUCCESS);
    CHECK(api_SQLDriverConnectA(conn, NULL, db, SQL_NTS, NULL, 0, NULL, SQL_DRIVER_NOPROMPT) == SQL_SUCCESS);
    CHECK(api_SQLAllocHandle(SQL_HANDLE_STMT, conn, &stmt) == SQL_SUCCESS);
    CHECK(api_SQLExecDirect(stmt, (SQLCHAR *)"CREATE TABLE test(id INTEGER UNIQUE, label TEXT)", SQL_NTS) ==
          SQL_SUCCESS);

    BYTE values[4 * 21 + 2], result[10], n[10];
    memset(values, 0x55, sizeof(values));
    memset(result, 0x55, sizeof(result));
    memset(n, 0x55, sizeof(n));
    SQLULEN offset = 1, processed;
    SQLUSMALLINT ops[4] = {SQL_PARAM_PROCEED, SQL_PARAM_IGNORE, SQL_PARAM_PROCEED, SQL_PARAM_PROCEED};
    SQLUSMALLINT status[4];
    SQLINTEGER ids[4] = {19, 0, 37, 19};
    for (int i = 0; i < 4; i++) {
        BYTE *row = values + 1 + 21 * i;
        SQLLEN len = i == 1 ? 1024 : SQL_NTS;
        memcpy(row, ids + i, 4);
        memcpy(row + 4, i == 0 ? "north" : "south", 6);
        memcpy(row + 12, &len, 8);
    }
    CHECK(api_SQLParamOptions(stmt, 4, (SQLULEN *)(n + 1)) == SQL_SUCCESS);
    SET(SQL_ATTR_PARAM_BIND_TYPE, 21);
    SET(SQL_ATTR_PARAM_BIND_OFFSET_PTR, &offset);
    SET(SQL_ATTR_PARAM_OPERATION_PTR, ops);
    SET(SQL_ATTR_PARAM_STATUS_PTR, result + 1);
    CHECK(api_SQLBindParameter(stmt, 1, SQL_PARAM_INPUT, SQL_C_LONG, SQL_INTEGER, 10, 0, values, 0, NULL) ==
          SQL_SUCCESS);
    CHECK(api_SQLBindParameter(stmt, 2, SQL_PARAM_INPUT, SQL_C_CHAR, SQL_VARCHAR, 7, 0, values + 4, 8,
                               (SQLLEN *)(values + 12)) == SQL_SUCCESS);
    CHECK(api_SQLPrepare(stmt, (SQLCHAR *)"INSERT INTO test VALUES (?,?)", SQL_NTS) == SQL_SUCCESS);
    CHECK(api_SQLExecute(stmt) == SQL_SUCCESS_WITH_INFO);
    SQLCHAR state[6];
    CHECK(api_SQLGetDiagRecA(SQL_HANDLE_STMT, stmt, 1, state, NULL, NULL, 0, NULL) == SQL_SUCCESS);
    CHECK(!memcmp(state, "23000", 6));
    memcpy(&processed, n + 1, 8);
    memcpy(status, result + 1, sizeof(status));
    CHECK(processed == 4 && status[0] == SQL_PARAM_SUCCESS && status[1] == SQL_PARAM_UNUSED);
    CHECK(status[2] == SQL_PARAM_SUCCESS && status[3] == SQL_PARAM_ERROR);
    CHECK(n[0] == 0x55 && n[9] == 0x55 && result[0] == 0x55 && result[9] == 0x55);
    SQLLEN count = -1;
    CHECK(api_SQLRowCount(stmt, &count) == SQL_SUCCESS && count == 1);
    CHECK(api_SQLMoreResults(stmt) == SQL_SUCCESS);
    CHECK(api_SQLRowCount(stmt, &count) == SQL_SUCCESS && count == 1);
    CHECK(api_SQLMoreResults(stmt) == SQL_NO_DATA);
    CHECK(api_SQLExecDirect(stmt, (SQLCHAR *)"SELECT group_concat(id||label) FROM test", SQL_NTS) ==
          SQL_SUCCESS);
    CHECK(api_SQLFetch(stmt) == SQL_SUCCESS);
    char out[32];
    CHECK(api_SQLGetData(stmt, 1, SQL_C_CHAR, out, sizeof(out), &count) == SQL_SUCCESS);
    CHECK(count == 15 && !memcmp(out, "19north,37south", 16));
    CHECK(api_SQLFreeHandle(SQL_HANDLE_STMT, stmt) == SQL_SUCCESS);
    CHECK(api_SQLDisconnect(conn) == SQL_SUCCESS);
    CHECK(api_SQLFreeHandle(SQL_HANDLE_DBC, conn) == SQL_SUCCESS);
    CHECK(api_SQLFreeHandle(SQL_HANDLE_ENV, env) == SQL_SUCCESS);
    puts("PASS odbc_arrays");
    return 0;
}
