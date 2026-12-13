// Self-contained Win64 ODBC catalog check. Only uses the in-memory SQLite driver.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <sql.h>
#include <sqlext.h>

#define LOAD(name)                                                      \
    __typeof__(&name) p_##name = (void *)GetProcAddress(module, #name); \
    CHECK(p_##name)
#define SLOT(name, ordinal) \
    LOAD(name);             \
    CHECK((void *)p_##name == (void *)GetProcAddress(module, MAKEINTRESOURCEA(ordinal)))

int main(void) {
    HMODULE module = LoadLibraryW(L"odbc32.dll");
    CHECK(module);
    LOAD(SQLAllocHandle);
    LOAD(SQLSetEnvAttr);
    LOAD(SQLDriverConnectA);
    LOAD(SQLGetFunctions);
    LOAD(SQLExecDirectA);
    LOAD(SQLNumResultCols);
    LOAD(SQLDescribeColA);
    LOAD(SQLFetch);
    LOAD(SQLRowCount);
    LOAD(SQLCloseCursor);
    LOAD(SQLGetDiagRecA);
    LOAD(SQLSetStmtAttr);
    LOAD(SQLTablesA);
    LOAD(SQLColumnsW);
    LOAD(SQLGetData);
    LOAD(SQLDisconnect);
    LOAD(SQLFreeHandle);
    SLOT(SQLColumnPrivileges, 56);
    SLOT(SQLColumnPrivilegesW, 156);
    SLOT(SQLColumnPrivilegesA, 256);
    SLOT(SQLProcedureColumns, 66);
    SLOT(SQLProcedureColumnsW, 166);
    SLOT(SQLProcedureColumnsA, 266);
    SLOT(SQLProcedures, 67);
    SLOT(SQLProceduresW, 167);
    SLOT(SQLProceduresA, 267);
    SLOT(SQLTablePrivileges, 70);
    SLOT(SQLTablePrivilegesW, 170);
    SLOT(SQLTablePrivilegesA, 270);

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
    SQLCHAR query[] = "CREATE TABLE sample(id INTEGER)";
    CHECK(p_SQLExecDirectA(stmt, query, SQL_NTS) == SQL_SUCCESS);
    SQLUSMALLINT bits[SQL_API_ODBC3_ALL_FUNCTIONS_SIZE];
    CHECK(p_SQLGetFunctions(dbc, SQL_API_ODBC3_ALL_FUNCTIONS, bits) == SQL_SUCCESS);
    CHECK(SQL_FUNC_EXISTS(bits, SQL_API_SQLCOLUMNPRIVILEGES));
    CHECK(SQL_FUNC_EXISTS(bits, SQL_API_SQLPROCEDURECOLUMNS));
    CHECK(SQL_FUNC_EXISTS(bits, SQL_API_SQLPROCEDURES));
    CHECK(SQL_FUNC_EXISTS(bits, SQL_API_SQLTABLEPRIVILEGES));

    SQLCHAR table[] = "sample", pattern[] = "%", state[6] = {0};
    BYTE unaligned[] = {0xa5, '%', 0, 0, 0, 0xa5};
    SQLWCHAR *wide = (SQLWCHAR *)(unaligned + 1);
    // The ninth argument is a signed SQLSMALLINT on the Win64 stack.
    CHECK(p_SQLProcedureColumnsW(stmt, NULL, 0, NULL, 0, wide, 1, wide, -2) == SQL_ERROR);
    CHECK(p_SQLGetDiagRecA(SQL_HANDLE_STMT, stmt, 1, state, NULL, NULL, 0, NULL) == SQL_SUCCESS);
    CHECK(!memcmp(state, "HY090", 6));
    CHECK(p_SQLColumnPrivileges(stmt, NULL, 0, NULL, 0, NULL, 0, NULL, 0) == SQL_ERROR);
    CHECK(p_SQLGetDiagRecA(SQL_HANDLE_STMT, stmt, 1, state, NULL, NULL, 0, NULL) == SQL_SUCCESS);
    CHECK(!memcmp(state, "HY009", 6));

#define EMPTY(call, columns, col, title, type)                                                     \
    do {                                                                                           \
        SQLSMALLINT count = -1, kind = 0;                                                          \
        SQLCHAR label[48] = {0};                                                                   \
        BYTE raw[sizeof(SQLLEN) + 2];                                                              \
        SQLLEN rows;                                                                               \
        memset(raw, 0xa5, sizeof(raw));                                                            \
        CHECK((call) == SQL_SUCCESS);                                                              \
        CHECK(p_SQLNumResultCols(stmt, &count) == SQL_SUCCESS && count == (columns));              \
        CHECK(p_SQLDescribeColA(stmt, col, label, sizeof(label), NULL, &kind, NULL, NULL, NULL) == \
              SQL_SUCCESS);                                                                        \
        CHECK(!strcmp((char *)label, title) && kind == (type));                                    \
        CHECK(p_SQLRowCount(stmt, (SQLLEN *)(raw + 1)) == SQL_SUCCESS);                            \
        memcpy(&rows, raw + 1, sizeof(rows));                                                      \
        CHECK(!rows && raw[0] == 0xa5 && raw[sizeof(raw) - 1] == 0xa5);                            \
        CHECK(p_SQLFetch(stmt) == SQL_NO_DATA);                                                    \
        CHECK(p_SQLCloseCursor(stmt) == SQL_SUCCESS);                                              \
    } while (0)
    EMPTY(p_SQLColumnPrivileges(stmt, NULL, 0, NULL, 0, table, 6, NULL, 0), 8, 4, "COLUMN_NAME", SQL_VARCHAR);
    EMPTY(p_SQLColumnPrivilegesA(stmt, NULL, 0, NULL, 0, table, SQL_NTS, pattern, 1), 8, 8, "IS_GRANTABLE",
          SQL_VARCHAR);
    EMPTY(p_SQLColumnPrivilegesW(stmt, NULL, 0, NULL, 0, L"sample", SQL_NTS, wide, SQL_NTS), 8, 5, "GRANTOR",
          SQL_VARCHAR);
    EMPTY(p_SQLProcedureColumns(stmt, NULL, 0, NULL, 0, NULL, 0, NULL, 0), 19, 8, "COLUMN_SIZE", SQL_INTEGER);
    EMPTY(p_SQLProcedureColumnsA(stmt, NULL, 0, NULL, 0, pattern, 1, NULL, 0), 19, 5, "COLUMN_TYPE",
          SQL_SMALLINT);
    EMPTY(p_SQLProcedureColumnsW(stmt, NULL, 0, NULL, 0, wide, 1, wide, SQL_NTS), 19, 18, "ORDINAL_POSITION",
          SQL_INTEGER);
    EMPTY(p_SQLProcedures(stmt, NULL, 0, NULL, 0, NULL, 0), 8, 3, "PROCEDURE_NAME", SQL_VARCHAR);
    EMPTY(p_SQLProceduresA(stmt, NULL, 0, NULL, 0, pattern, SQL_NTS), 8, 8, "PROCEDURE_TYPE", SQL_SMALLINT);
    EMPTY(p_SQLProceduresW(stmt, NULL, 0, NULL, 0, wide, 1), 8, 1, "PROCEDURE_CAT", SQL_VARCHAR);
    EMPTY(p_SQLTablePrivileges(stmt, NULL, 0, NULL, 0, NULL, 0), 7, 4, "GRANTOR", SQL_VARCHAR);
    EMPTY(p_SQLTablePrivilegesA(stmt, NULL, 0, NULL, 0, table, 6), 7, 5, "GRANTEE", SQL_VARCHAR);
    EMPTY(p_SQLTablePrivilegesW(stmt, NULL, 0, NULL, 0, wide, 1), 7, 6, "PRIVILEGE", SQL_VARCHAR);
    CHECK(p_SQLSetStmtAttr(stmt, SQL_ATTR_METADATA_ID, (SQLPOINTER)SQL_TRUE, 0) == SQL_SUCCESS);
    CHECK(p_SQLTablePrivileges(stmt, NULL, 0, NULL, 0, table, 6) == SQL_ERROR);
    CHECK(p_SQLGetDiagRecA(SQL_HANDLE_STMT, stmt, 1, state, NULL, NULL, 0, NULL) == SQL_SUCCESS);
    CHECK(!memcmp(state, "HY009", 6));
    // SQL_ATTR_METADATA_ID also turns off pattern matching for SQLTables
    // and SQLColumns. A quoted name can contain a double quote or a blank.
    SQLCHAR ddl[] = "CREATE TABLE \"a_b%\\c\" (\"q\"\"_% \" TEXT, \"q\"\"XY \" TEXT)";
    SQLCHAR qualified[] = "\"a_b%\\c\"   ", empty[] = "", out[24];
    SQLLEN length;
    CHECK(p_SQLExecDirectA(stmt, ddl, SQL_NTS) == SQL_SUCCESS);
    CHECK(p_SQLTablesA(stmt, NULL, 0, empty, 0, qualified, SQL_NTS, NULL, 0) == SQL_SUCCESS);
    CHECK(p_SQLFetch(stmt) == SQL_SUCCESS);
    CHECK(p_SQLGetData(stmt, 3, SQL_C_CHAR, out, sizeof(out), &length) == SQL_SUCCESS);
    CHECK(length == 6 && !strcmp((char *)out, "a_b%\\c"));
    CHECK(p_SQLFetch(stmt) == SQL_NO_DATA);
    CHECK(p_SQLCloseCursor(stmt) == SQL_SUCCESS);
    CHECK(p_SQLColumnsW(stmt, NULL, 0, L"", 0, L"a_b%\\c", 6, L"\"q\"\"_% \"", SQL_NTS) == SQL_SUCCESS);
    CHECK(p_SQLFetch(stmt) == SQL_SUCCESS);
    CHECK(p_SQLGetData(stmt, 4, SQL_C_CHAR, out, sizeof(out), &length) == SQL_SUCCESS);
    CHECK(length == 5 && !strcmp((char *)out, "q\"_% "));
    CHECK(p_SQLFetch(stmt) == SQL_NO_DATA);
    CHECK(p_SQLCloseCursor(stmt) == SQL_SUCCESS);
    CHECK(p_SQLFreeHandle(SQL_HANDLE_STMT, stmt) == SQL_SUCCESS);
    CHECK(p_SQLDisconnect(dbc) == SQL_SUCCESS);
    CHECK(p_SQLFreeHandle(SQL_HANDLE_DBC, dbc) == SQL_SUCCESS);
    CHECK(p_SQLFreeHandle(SQL_HANDLE_ENV, env) == SQL_SUCCESS);
    CHECK(FreeLibrary(module));
    puts("PASS odbc_catalog");
    return 0;
}
