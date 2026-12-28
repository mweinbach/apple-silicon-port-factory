// ODBCCU32 shares statement state with ODBC32. Its slot 6 is unrelated
// to SQLColAttributes. Check the Wine declaration without calling it.
#undef _WIN32_WINNT
#include "check.h"
#include <sql.h>
#include <sqlext.h>

#define LOAD(mod, fn)                                          \
    __typeof__(&fn) p_##fn = (void *)GetProcAddress(mod, #fn); \
    CHECK(p_##fn)
#define CURSOR(fn, n) \
    LOAD(cursor, fn); \
    CHECK((void *)p_##fn == (void *)GetProcAddress(cursor, MAKEINTRESOURCEA(n)))

int main(void) {
    HMODULE driver = LoadLibraryW(L"odbc32.dll");
    HMODULE cursor = LoadLibraryW(L"odbccu32.dll");
    CHECK(driver && cursor && driver != cursor);
    LOAD(driver, SQLAllocHandle);
    LOAD(driver, SQLSetEnvAttr);
    LOAD(driver, SQLDriverConnectA);
    LOAD(driver, SQLDisconnect);
    LOAD(driver, SQLColAttributes);
    CHECK((void *)p_SQLColAttributes == (void *)GetProcAddress(driver, MAKEINTRESOURCEA(6)));
    FARPROC release = GetProcAddress(cursor, "ReleaseCLStmtResources");
    CHECK(release && release == GetProcAddress(cursor, MAKEINTRESOURCEA(6)));
    CHECK((void *)release != (void *)p_SQLColAttributes);
    CHECK(!GetProcAddress(cursor, MAKEINTRESOURCEA(24)));
    CHECK(GetLastError() == ERROR_PROC_NOT_FOUND);
    CHECK(!GetProcAddress(cursor, "SQLColAttributes"));
    CHECK(!GetProcAddress(cursor, "SQLAllocHandle"));

    CURSOR(SQLBindCol, 4);
    CURSOR(SQLCancel, 5);
    CURSOR(SQLExecDirect, 11);
    CURSOR(SQLFetch, 13);
    CURSOR(SQLCloseCursor, 26);
    CURSOR(SQLFreeHandle, 31);
    CHECK(p_SQLCancel(NULL) == SQL_INVALID_HANDLE);
    SQLHENV env = NULL;
    SQLHDBC dbc = NULL;
    SQLHSTMT stmt = NULL;
    SQLCHAR connection[] = "Driver={SQLite3 ODBC Driver};Database=:memory:;";
    CHECK(p_SQLAllocHandle(SQL_HANDLE_ENV, NULL, &env) == SQL_SUCCESS);
    CHECK(p_SQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, (SQLPOINTER)SQL_OV_ODBC3, 0) == SQL_SUCCESS);
    CHECK(p_SQLAllocHandle(SQL_HANDLE_DBC, env, &dbc) == SQL_SUCCESS);
    CHECK(p_SQLDriverConnectA(dbc, NULL, connection, SQL_NTS, NULL, 0, NULL, SQL_DRIVER_NOPROMPT) ==
          SQL_SUCCESS);
    CHECK(p_SQLAllocHandle(SQL_HANDLE_STMT, dbc, &stmt) == SQL_SUCCESS);

    SQLCHAR query[] = "SELECT 42 UNION ALL SELECT -17";
    CHECK(p_SQLExecDirect(stmt, query, SQL_NTS) == SQL_SUCCESS);
    BYTE value[sizeof(SQLINTEGER) + 2], length[sizeof(SQLLEN) + 2];
    memset(value, 0xc5, sizeof(value));
    memset(length, 0x5c, sizeof(length));
    CHECK(p_SQLBindCol(stmt, 1, SQL_C_LONG, value + 1, sizeof(SQLINTEGER), (SQLLEN *)(void *)(length + 1)) ==
          SQL_SUCCESS);
    for (int i = 0; i < 2; ++i) {
        SQLINTEGER v;
        SQLLEN n;
        CHECK(p_SQLFetch(stmt) == SQL_SUCCESS);
        memcpy(&v, value + 1, sizeof(v));
        memcpy(&n, length + 1, sizeof(n));
        CHECK(v == (i == 0 ? 42 : -17) && n == sizeof(v));
        CHECK(value[0] == 0xc5 && value[sizeof(value) - 1] == 0xc5);
        CHECK(length[0] == 0x5c && length[sizeof(length) - 1] == 0x5c);
    }
    CHECK(p_SQLFetch(stmt) == SQL_NO_DATA);
    CHECK(p_SQLCloseCursor(stmt) == SQL_SUCCESS);
    CHECK(p_SQLCancel(stmt) == SQL_SUCCESS);
    CHECK(p_SQLFreeHandle(SQL_HANDLE_STMT, stmt) == SQL_SUCCESS);
    CHECK(p_SQLCancel(stmt) == SQL_INVALID_HANDLE);
    CHECK(p_SQLDisconnect(dbc) == SQL_SUCCESS);
    CHECK(p_SQLFreeHandle(SQL_HANDLE_DBC, dbc) == SQL_SUCCESS);
    CHECK(p_SQLFreeHandle(SQL_HANDLE_ENV, env) == SQL_SUCCESS);
    CHECK(FreeLibrary(cursor) && FreeLibrary(driver));
    puts("PASS odbc_cursor");
    return 0;
}
