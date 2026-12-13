/* In-memory SQLite. Verify ODBC32!#58 and ODBCCU32!#78 with real Win64 buffers. */
#undef _WIN32_WINNT
#include "check.h"
#include <sql.h>
#include <sqlext.h>

#define API(dll, name)                                                 \
    __typeof__(&name) api_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(api_##name)
#define ATTR(a, x) CHECK(api_SQLSetStmtAttr(stmt, (a), (SQLPOINTER)(x), 0) == SQL_SUCCESS)
_Static_assert(sizeof(SQLLEN) == 8 && sizeof(SQLULEN) == 8 && sizeof(SQLINTEGER) == 4, "Win64 ODBC lengths");

int main(void) {
    HMODULE driver = LoadLibraryW(L"odbc32.dll");
    HMODULE cursor = LoadLibraryW(L"odbccu32.dll");
    CHECK(driver && cursor);
    API(driver, SQLAllocHandle);
    API(driver, SQLSetEnvAttr);
    API(driver, SQLDriverConnectA);
    API(driver, SQLGetFunctions);
    API(driver, SQLSetStmtAttr);
    API(driver, SQLExecDirectA);
    API(driver, SQLPrepareW);
    API(driver, SQLDescribeParam);
    API(driver, SQLGetDiagRecA);
    API(driver, SQLBindCol);
    API(driver, SQLFetchScroll);
    API(driver, SQLColAttribute);
    API(driver, SQLFreeHandle);
    API(driver, SQLDisconnect);
    API(cursor, SQLBulkOperations);
    CHECK((void *)api_SQLDescribeParam == (void *)GetProcAddress(driver, MAKEINTRESOURCEA(58)));
    __typeof__(&SQLBulkOperations) bulk = (void *)GetProcAddress(cursor, MAKEINTRESOURCEA(78));
    CHECK(bulk && bulk == api_SQLBulkOperations);
    CHECK(bulk(NULL, SQL_FETCH_BY_BOOKMARK) == SQL_INVALID_HANDLE);
    SQLHENV env = NULL;
    SQLHDBC db = NULL;
    SQLHSTMT stmt = NULL;
    SQLCHAR connection[] = "Driver={SQLite3 ODBC Driver};Database=:memory:;";
    CHECK(api_SQLAllocHandle(SQL_HANDLE_ENV, NULL, &env) == SQL_SUCCESS);
    CHECK(api_SQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, (SQLPOINTER)SQL_OV_ODBC3, 0) == SQL_SUCCESS);
    CHECK(api_SQLAllocHandle(SQL_HANDLE_DBC, env, &db) == SQL_SUCCESS);
    CHECK(api_SQLDriverConnectA(db, NULL, connection, SQL_NTS, NULL, 0, NULL, SQL_DRIVER_NOPROMPT) ==
          SQL_SUCCESS);
    SQLUSMALLINT functions[SQL_API_ODBC3_ALL_FUNCTIONS_SIZE] = {0};
    CHECK(api_SQLGetFunctions(db, SQL_API_ODBC3_ALL_FUNCTIONS, functions) == SQL_SUCCESS);
    CHECK(SQL_FUNC_EXISTS(functions, SQL_API_SQLBULKOPERATIONS));
    CHECK(SQL_FUNC_EXISTS(functions, SQL_API_SQLDESCRIBEPARAM));
    CHECK(api_SQLAllocHandle(SQL_HANDLE_STMT, db, &stmt) == SQL_SUCCESS);
    SQLCHAR ddl[] = "CREATE TABLE scores(label VARCHAR(41) NOT NULL, id INTEGER)";
    CHECK(api_SQLExecDirectA(stmt, ddl, SQL_NTS) == SQL_SUCCESS);
    CHECK(api_SQLPrepareW(stmt, L"INSERT INTO scores(id,label) VALUES (?,?) /* ? */", SQL_NTS) ==
          SQL_SUCCESS);
    BYTE out[16];
    memset(out, 0xa5, sizeof(out));
    CHECK(api_SQLDescribeParam(stmt, 2, (SQLSMALLINT *)(out + 1), (SQLULEN *)(out + 3),
                               (SQLSMALLINT *)(out + 11), (SQLSMALLINT *)(out + 13)) == SQL_SUCCESS);
    SQLSMALLINT kind, scale, nullable;
    SQLULEN width;
    memcpy(&kind, out + 1, 2);
    memcpy(&width, out + 3, 8);
    memcpy(&scale, out + 11, 2);
    memcpy(&nullable, out + 13, 2);
    CHECK(kind == SQL_VARCHAR && width == 41 && !scale && nullable == SQL_NO_NULLS);
    CHECK(out[0] == 0xa5 && out[15] == 0xa5);
    CHECK(api_SQLDescribeParam(stmt, 3, NULL, NULL, NULL, NULL) == SQL_ERROR);
    SQLCHAR state[6];
    CHECK(api_SQLGetDiagRecA(SQL_HANDLE_STMT, stmt, 1, state, NULL, NULL, 0, NULL) == SQL_SUCCESS);
    CHECK(!memcmp(state, "07009", 6));
    CHECK(api_SQLFreeHandle(SQL_HANDLE_STMT, stmt) == SQL_SUCCESS);
    CHECK(api_SQLAllocHandle(SQL_HANDLE_STMT, db, &stmt) == SQL_SUCCESS);

    BYTE keys[18], val[10], lengths[18], saved[8];
    SQLUSMALLINT status[2] = {3, 3};
    SQLULEN count = 99;
    memset(keys, 0xa5, sizeof(keys));
    memset(val, 0xa5, sizeof(val));
    memset(lengths, 0xa5, sizeof(lengths));
    ATTR(SQL_ATTR_USE_BOOKMARKS, SQL_UB_VARIABLE);
    ATTR(SQL_ATTR_ROW_ARRAY_SIZE, 2);
    ATTR(SQL_ATTR_ROWS_FETCHED_PTR, &count);
    ATTR(SQL_ATTR_ROW_STATUS_PTR, status);
    SQLCHAR query[] = "VALUES (131), (-503)";
    CHECK(api_SQLExecDirectA(stmt, query, SQL_NTS) == SQL_SUCCESS);
    SQLLEN size = 0;
    CHECK(api_SQLColAttribute(stmt, 0, SQL_DESC_OCTET_LENGTH, NULL, 0, NULL, &size) == SQL_SUCCESS &&
          size == 8);
    CHECK(api_SQLBindCol(stmt, 0, SQL_C_VARBOOKMARK, keys + 1, size, NULL) == SQL_SUCCESS);
    CHECK(api_SQLBindCol(stmt, 1, SQL_C_LONG, val + 1, 0, (SQLLEN *)(lengths + 1)) == SQL_SUCCESS);
    CHECK(api_SQLFetchScroll(stmt, SQL_FETCH_FIRST, 0) == SQL_SUCCESS);
    CHECK(count == 2 && status[0] == SQL_ROW_SUCCESS && status[1] == SQL_ROW_SUCCESS);
    memcpy(saved, keys + 1, 8);
    memcpy(keys + 1, keys + 9, 8);
    memcpy(keys + 9, saved, 8);
    CHECK(bulk(stmt, SQL_FETCH_BY_BOOKMARK) == SQL_SUCCESS);
    SQLINTEGER values[2];
    SQLLEN lens[2];
    memcpy(values, val + 1, sizeof(values));
    memcpy(lens, lengths + 1, sizeof(lens));
    CHECK(count == 2 && values[0] == -503 && values[1] == 131 && lens[0] == 4 && lens[1] == 4);
    memset(keys + 1, 0, 8);
    CHECK(bulk(stmt, SQL_FETCH_BY_BOOKMARK) == SQL_SUCCESS_WITH_INFO);
    CHECK(count == 1 && status[0] == SQL_ROW_ERROR && status[1] == SQL_ROW_SUCCESS);
    CHECK(api_SQLGetDiagRecA(SQL_HANDLE_STMT, stmt, 1, state, NULL, NULL, 0, NULL) == SQL_SUCCESS);
    CHECK(!memcmp(state, "HY111", 6));
    CHECK(keys[0] == 0xa5 && keys[17] == 0xa5 && val[0] == 0xa5 && val[9] == 0xa5);
    CHECK(lengths[0] == 0xa5 && lengths[17] == 0xa5);
    CHECK(api_SQLFreeHandle(SQL_HANDLE_STMT, stmt) == SQL_SUCCESS);
    CHECK(api_SQLDisconnect(db) == SQL_SUCCESS);
    CHECK(api_SQLFreeHandle(SQL_HANDLE_DBC, db) == SQL_SUCCESS);
    CHECK(api_SQLFreeHandle(SQL_HANDLE_ENV, env) == SQL_SUCCESS);
    CHECK(FreeLibrary(cursor) && FreeLibrary(driver));
    puts("PASS odbc_bookmarks");
    return 0;
}
