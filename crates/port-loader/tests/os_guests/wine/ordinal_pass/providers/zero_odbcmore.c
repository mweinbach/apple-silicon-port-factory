// Win64 guest test for verified local ODBC extensions:
// - odbc32.dll!ODBCSharedTraceFlag (#300) data export + SQL_ATTR_TRACE / SQL_ATTR_TRACEFILE
// - odbccp32.dll!SQLCreateDataSourceExW (#230) machine & File DSN creation + local SQLite connect
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <sql.h>
#include <sqlext.h>
#include <odbcinst.h>

typedef enum _LOCAL_DSN_TYPE {
    LOCAL_evCreateAnyDSN = 0,
    LOCAL_evCreateMachineDSN = 1,
    LOCAL_evCreateUserDSN = 2,
    LOCAL_evCreateSystemDSN = 3,
    LOCAL_evCreateFileDSN = 4
} LOCAL_DSN_TYPE;

#define LOCAL_DSNC_ATTEMPT_CONN 0x00000001u
#define LOCAL_DSNC_DRIVER_ONLY  0x00000002u

typedef struct _LOCAL_ODBC_CREATE_DATASOURCE_INFOW {
    DWORD          dwSize;
    HWND           hwndParent;
    LOCAL_DSN_TYPE DSNType;
    LOCAL_DSN_TYPE DSNRestrictType;
    DWORD          dwCIFlags;
    WCHAR          szDSNName[_MAX_PATH + 1];
    LPWSTR         szParentDir;
} LOCAL_ODBC_CREATE_DATASOURCE_INFOW;

_Static_assert(sizeof(LOCAL_ODBC_CREATE_DATASOURCE_INFOW) == 560, "ODBC_CREATE_DATASOURCE_INFOW size");
_Static_assert(offsetof(LOCAL_ODBC_CREATE_DATASOURCE_INFOW, hwndParent) == 8, "hwndParent offset");
_Static_assert(offsetof(LOCAL_ODBC_CREATE_DATASOURCE_INFOW, DSNType) == 16, "DSNType offset");
_Static_assert(offsetof(LOCAL_ODBC_CREATE_DATASOURCE_INFOW, DSNRestrictType) == 20, "DSNRestrictType offset");
_Static_assert(offsetof(LOCAL_ODBC_CREATE_DATASOURCE_INFOW, dwCIFlags) == 24, "dwCIFlags offset");
_Static_assert(offsetof(LOCAL_ODBC_CREATE_DATASOURCE_INFOW, szDSNName) == 28, "szDSNName offset");
_Static_assert(offsetof(LOCAL_ODBC_CREATE_DATASOURCE_INFOW, szParentDir) == 552, "szParentDir offset");

typedef BOOL (INSTAPI *PFN_SQLCreateDataSourceExW)(LOCAL_ODBC_CREATE_DATASOURCE_INFOW *);

static int check_dbc_sqlstate(
    __typeof__(&SQLGetDiagRecA) get_diag,
    SQLHDBC dbc,
    const char *expected
) {
    SQLCHAR state[6] = {0};
    SQLRETURN rc = get_diag(SQL_HANDLE_DBC, dbc, 1, state, NULL, NULL, 0, NULL);
    return rc == SQL_SUCCESS && memcmp(state, expected, 5) == 0;
}

static int run_scalar_query(
    __typeof__(&SQLAllocHandle) alloc_handle,
    __typeof__(&SQLFreeHandle) free_handle,
    __typeof__(&SQLExecDirectW) exec_direct_w,
    __typeof__(&SQLFetch) fetch,
    __typeof__(&SQLGetData) get_data,
    SQLHDBC dbc,
    const WCHAR *sql,
    const char *expected
) {
    SQLHSTMT stmt = NULL;
    if (alloc_handle(SQL_HANDLE_STMT, dbc, &stmt) != SQL_SUCCESS) return 0;
    if (exec_direct_w(stmt, (SQLWCHAR *)sql, SQL_NTS) != SQL_SUCCESS) {
        free_handle(SQL_HANDLE_STMT, stmt);
        return 0;
    }
    if (fetch(stmt) != SQL_SUCCESS) {
        free_handle(SQL_HANDLE_STMT, stmt);
        return 0;
    }
    char out[64] = {0};
    SQLLEN ind = 0;
    SQLRETURN rc = get_data(stmt, 1, SQL_C_CHAR, out, (SQLLEN)sizeof(out), &ind);
    free_handle(SQL_HANDLE_STMT, stmt);
    return rc == SQL_SUCCESS && ind == (SQLLEN)strlen(expected) && strcmp(out, expected) == 0;
}

int main(void) {
    HMODULE odbc = LoadLibraryW(L"odbc32.dll");
    HMODULE cp = LoadLibraryW(L"odbccp32.dll");
    CHECK(odbc && cp);

    // 1. Export name and ordinal identity
    volatile DWORD *pTraceFlag = (volatile DWORD *)(void *)GetProcAddress(odbc, "ODBCSharedTraceFlag");
    void *pTraceFlagOrd = (void *)GetProcAddress(odbc, MAKEINTRESOURCEA(300));
    CHECK(pTraceFlag != NULL && (void *)pTraceFlag == pTraceFlagOrd);

    PFN_SQLCreateDataSourceExW pCreateExW =
        (PFN_SQLCreateDataSourceExW)(void *)GetProcAddress(cp, "SQLCreateDataSourceExW");
    void *pCreateExWOrd = (void *)GetProcAddress(cp, MAKEINTRESOURCEA(230));
    CHECK(pCreateExW != NULL && (void *)pCreateExW == pCreateExWOrd);

    __typeof__(&SQLAllocHandle) pAllocHandle = (void *)GetProcAddress(odbc, "SQLAllocHandle");
    __typeof__(&SQLFreeHandle) pFreeHandle = (void *)GetProcAddress(odbc, "SQLFreeHandle");
    __typeof__(&SQLSetEnvAttr) pSetEnvAttr = (void *)GetProcAddress(odbc, "SQLSetEnvAttr");
    __typeof__(&SQLSetConnectAttrA) pSetConnAttrA = (void *)GetProcAddress(odbc, "SQLSetConnectAttrA");
    __typeof__(&SQLSetConnectAttrW) pSetConnAttrW = (void *)GetProcAddress(odbc, "SQLSetConnectAttrW");
    __typeof__(&SQLGetConnectAttrA) pGetConnAttrA = (void *)GetProcAddress(odbc, "SQLGetConnectAttrA");
    __typeof__(&SQLGetConnectAttrW) pGetConnAttrW = (void *)GetProcAddress(odbc, "SQLGetConnectAttrW");
    __typeof__(&SQLGetConnectOptionA) pGetConnOptA = (void *)GetProcAddress(odbc, "SQLGetConnectOptionA");
    __typeof__(&SQLGetDiagRecA) pGetDiagRecA = (void *)GetProcAddress(odbc, "SQLGetDiagRecA");
    __typeof__(&SQLConnectW) pConnectW = (void *)GetProcAddress(odbc, "SQLConnectW");
    __typeof__(&SQLDriverConnectW) pDriverConnectW = (void *)GetProcAddress(odbc, "SQLDriverConnectW");
    __typeof__(&SQLDisconnect) pDisconnect = (void *)GetProcAddress(odbc, "SQLDisconnect");
    __typeof__(&SQLExecDirectW) pExecDirectW = (void *)GetProcAddress(odbc, "SQLExecDirectW");
    __typeof__(&SQLFetch) pFetch = (void *)GetProcAddress(odbc, "SQLFetch");
    __typeof__(&SQLGetData) pGetData = (void *)GetProcAddress(odbc, "SQLGetData");

    __typeof__(&SQLInstallerError) pInstallerError = (void *)GetProcAddress(cp, "SQLInstallerError");
    __typeof__(&SQLSetConfigMode) pSetConfigMode = (void *)GetProcAddress(cp, "SQLSetConfigMode");
    __typeof__(&SQLGetPrivateProfileStringW) pGetProfileW =
        (void *)GetProcAddress(cp, "SQLGetPrivateProfileStringW");
    __typeof__(&SQLReadFileDSNW) pReadFileDsnW = (void *)GetProcAddress(cp, "SQLReadFileDSNW");
    __typeof__(&SQLRemoveDSNFromIniW) pRemoveDsnW = (void *)GetProcAddress(cp, "SQLRemoveDSNFromIniW");
    __typeof__(&SQLWriteFileDSNW) pWriteFileDsnW = (void *)GetProcAddress(cp, "SQLWriteFileDSNW");

    CHECK(pAllocHandle && pFreeHandle && pSetEnvAttr);
    CHECK(pSetConnAttrA && pSetConnAttrW && pGetConnAttrA && pGetConnAttrW && pGetConnOptA);
    CHECK(pGetDiagRecA && pConnectW && pDriverConnectW && pDisconnect);
    CHECK(pExecDirectW && pFetch && pGetData);
    CHECK(pInstallerError && pSetConfigMode && pGetProfileW && pReadFileDsnW && pRemoveDsnW && pWriteFileDsnW);

    CHECK(!pCreateExW(NULL));
    // 2. ODBCSharedTraceFlag + SQL_ATTR_TRACE / SQL_ATTR_TRACEFILE
    SQLHENV env = NULL;
    SQLHDBC dbc1 = NULL, dbc2 = NULL;
    CHECK(pAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &env) == SQL_SUCCESS);
    CHECK(pSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, (SQLPOINTER)SQL_OV_ODBC3, 0) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_DBC, env, &dbc1) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_DBC, env, &dbc2) == SQL_SUCCESS);

    unsigned char unaligned_out[16];
    memset(unaligned_out, 0xCC, sizeof(unaligned_out));
    DWORD trace_val = 99;
    SQLINTEGER trace_len = 0;

    CHECK(*pTraceFlag == 0);
    CHECK(pGetConnAttrA(dbc1, SQL_ATTR_TRACE, unaligned_out + 1, 0, (SQLINTEGER *)(unaligned_out + 7)) == SQL_SUCCESS);
    memcpy(&trace_val, unaligned_out + 1, sizeof(trace_val));
    memcpy(&trace_len, unaligned_out + 7, sizeof(trace_len));
    CHECK(trace_val == SQL_OPT_TRACE_OFF && trace_len == 4);
    CHECK(unaligned_out[0] == 0xCC && unaligned_out[11] == 0xCC);

    *pTraceFlag = 1;
    CHECK(pGetConnAttrA(NULL, SQL_ATTR_TRACE, &trace_val, 0, &trace_len) == SQL_SUCCESS && trace_val == SQL_OPT_TRACE_ON);
    CHECK(pGetConnAttrA(dbc1, SQL_ATTR_TRACE, &trace_val, 0, &trace_len) == SQL_SUCCESS && trace_val == SQL_OPT_TRACE_ON);
    CHECK(pGetConnAttrA(dbc2, SQL_ATTR_TRACE, &trace_val, 0, &trace_len) == SQL_SUCCESS && trace_val == SQL_OPT_TRACE_ON);

    // Per-connection disable overrides shared flag locally only
    CHECK(pSetConnAttrA(dbc1, SQL_ATTR_TRACE, (SQLPOINTER)SQL_OPT_TRACE_OFF, 0) == SQL_SUCCESS);
    CHECK(pGetConnAttrA(dbc1, SQL_ATTR_TRACE, &trace_val, 0, &trace_len) == SQL_SUCCESS && trace_val == SQL_OPT_TRACE_OFF);
    CHECK(pGetConnAttrA(dbc2, SQL_ATTR_TRACE, &trace_val, 0, &trace_len) == SQL_SUCCESS && trace_val == SQL_OPT_TRACE_ON);
    CHECK(*pTraceFlag == 1);

    // Invalid trace value rejected with HY024
    CHECK(pSetConnAttrA(dbc1, SQL_ATTR_TRACE, (SQLPOINTER)2, 0) == SQL_ERROR);
    CHECK(check_dbc_sqlstate(pGetDiagRecA, dbc1, "HY024"));

    // Turning shared flag off disables dbc2 and NULL default
    *pTraceFlag = 0;
    CHECK(pGetConnAttrA(dbc2, SQL_ATTR_TRACE, &trace_val, 0, &trace_len) == SQL_SUCCESS && trace_val == SQL_OPT_TRACE_OFF);
    CHECK(pGetConnAttrA(NULL, SQL_ATTR_TRACE, &trace_val, 0, &trace_len) == SQL_SUCCESS && trace_val == SQL_OPT_TRACE_OFF);

    // Trace file A/W + truncation + ODBC 2.x GetConnectOption
    char tf_a[64] = {0};
    SQLINTEGER tf_len = 0;
    CHECK(pGetConnAttrA(dbc1, SQL_ATTR_TRACEFILE, tf_a, sizeof(tf_a), &tf_len) == SQL_SUCCESS);
    CHECK(tf_len == 8 && strcmp(tf_a, "\\SQL.LOG") == 0);

    const WCHAR *custom_tf = L"C:\\OdbcTrace\\guest.log";
    CHECK(pSetConnAttrW(dbc1, SQL_ATTR_TRACEFILE, (SQLPOINTER)custom_tf, SQL_NTS) == SQL_SUCCESS);
    WCHAR tf_w[64] = {0};
    CHECK(pGetConnAttrW(dbc1, SQL_ATTR_TRACEFILE, tf_w, (SQLINTEGER)sizeof(tf_w), &tf_len) == SQL_SUCCESS);
    CHECK(tf_len == (SQLINTEGER)(wcslen(custom_tf) * sizeof(WCHAR)));
    CHECK(wcscmp(tf_w, custom_tf) == 0);

    char opt_tf[256] = {0};
    CHECK(pGetConnOptA(dbc1, SQL_OPT_TRACEFILE, opt_tf) == SQL_SUCCESS);
    CHECK(strcmp(opt_tf, "C:\\OdbcTrace\\guest.log") == 0);

    char small_tf[5] = {0};
    CHECK(pGetConnAttrA(dbc1, SQL_ATTR_TRACEFILE, small_tf, sizeof(small_tf), &tf_len) == SQL_SUCCESS_WITH_INFO);
    CHECK(check_dbc_sqlstate(pGetDiagRecA, dbc1, "01004") && strcmp(small_tf, "C:\\O") == 0);

    // 3. SQLCreateDataSourceExW negative validation
    DWORD err_code = 0;
    CHECK(!pCreateExW(NULL));
    CHECK(pInstallerError(1, &err_code, NULL, 0, NULL) == SQL_SUCCESS_WITH_INFO);
    CHECK(err_code == ODBC_ERROR_INVALID_PARAM_SEQUENCE);

    LOCAL_ODBC_CREATE_DATASOURCE_INFOW bad = {0};
    bad.dwSize = 128;
    bad.DSNType = LOCAL_evCreateUserDSN;
    wcscpy(bad.szDSNName, L"BadSize");
    CHECK(!pCreateExW(&bad));
    CHECK(pInstallerError(1, &err_code, NULL, 0, NULL) == SQL_SUCCESS_WITH_INFO);
    CHECK(err_code == ODBC_ERROR_INVALID_BUFF_LEN);

    memset(&bad, 0, sizeof(bad));
    bad.dwSize = sizeof(bad);
    bad.DSNType = LOCAL_evCreateUserDSN;
    bad.dwCIFlags = 0x4;
    wcscpy(bad.szDSNName, L"BadFlags");
    CHECK(!pCreateExW(&bad));
    CHECK(pInstallerError(1, &err_code, NULL, 0, NULL) == SQL_SUCCESS_WITH_INFO);
    CHECK(err_code == ODBC_ERROR_INVALID_PARAM_SEQUENCE);

    bad.dwCIFlags = 0;
    bad.DSNType = LOCAL_evCreateSystemDSN;
    bad.DSNRestrictType = LOCAL_evCreateUserDSN;
    CHECK(!pCreateExW(&bad));
    CHECK(pInstallerError(1, &err_code, NULL, 0, NULL) == SQL_SUCCESS_WITH_INFO);
    CHECK(err_code == ODBC_ERROR_INVALID_PARAM_SEQUENCE);

    bad.DSNType = LOCAL_evCreateUserDSN;
    bad.DSNRestrictType = LOCAL_evCreateAnyDSN;
    wcscpy(bad.szDSNName, L"Bad[Dsn]");
    CHECK(!pCreateExW(&bad));
    CHECK(pInstallerError(1, &err_code, NULL, 0, NULL) == SQL_SUCCESS_WITH_INFO);
    CHECK(err_code == ODBC_ERROR_INVALID_DSN);

    bad.DSNType = LOCAL_evCreateFileDSN;
    wcscpy(bad.szDSNName, L"bad*file");
    CHECK(!pCreateExW(&bad));
    CHECK(pInstallerError(1, &err_code, NULL, 0, NULL) == SQL_SUCCESS_WITH_INFO);
    CHECK(err_code == ODBC_ERROR_INVALID_PATH);

    // 4. Positive User DSN via unaligned struct + SQLConnectW + real SQLite query
    unsigned char raw_info[sizeof(LOCAL_ODBC_CREATE_DATASOURCE_INFOW) + 2];
    memset(raw_info, 0x5A, sizeof(raw_info));
    LOCAL_ODBC_CREATE_DATASOURCE_INFOW user_info = {0};
    user_info.dwSize = sizeof(user_info);
    user_info.DSNType = LOCAL_evCreateAnyDSN;
    user_info.DSNRestrictType = LOCAL_evCreateMachineDSN;
    user_info.dwCIFlags = LOCAL_DSNC_ATTEMPT_CONN;
    wcscpy(user_info.szDSNName, L"GuestExUserDsn");
    memcpy(raw_info + 1, &user_info, sizeof(user_info));
    CHECK(pCreateExW((LOCAL_ODBC_CREATE_DATASOURCE_INFOW *)(raw_info + 1)));
    CHECK(raw_info[0] == 0x5A && raw_info[sizeof(raw_info) - 1] == 0x5A);
    memcpy(&user_info, raw_info + 1, sizeof(user_info));
    CHECK(user_info.DSNType == LOCAL_evCreateUserDSN);

    CHECK(pConnectW(dbc1, (SQLWCHAR *)L"GuestExUserDsn", SQL_NTS, NULL, 0, NULL, 0) == SQL_SUCCESS);
    CHECK(run_scalar_query(pAllocHandle, pFreeHandle, pExecDirectW, pFetch, pGetData, dbc1, L"SELECT 1337", "1337"));
    CHECK(pDisconnect(dbc1) == SQL_SUCCESS);

    // 5. Positive System DSN mode with DSNC_DRIVER_ONLY
    CHECK(pSetConfigMode(ODBC_SYSTEM_DSN));
    LOCAL_ODBC_CREATE_DATASOURCE_INFOW sys_info = {0};
    sys_info.dwSize = sizeof(sys_info);
    sys_info.DSNType = LOCAL_evCreateAnyDSN;
    sys_info.DSNRestrictType = LOCAL_evCreateMachineDSN;
    sys_info.dwCIFlags = LOCAL_DSNC_DRIVER_ONLY;
    wcscpy(sys_info.szDSNName, L"GuestExSysDsn");
    CHECK(pCreateExW(&sys_info));
    CHECK(sys_info.DSNType == LOCAL_evCreateSystemDSN);
    WCHAR prof_val[64] = {0};
    CHECK(pGetProfileW(L"GuestExSysDsn", L"Driver", L"?", prof_val, 64, L"ODBC.INI") > 0);
    CHECK(wcscmp(prof_val, L"SQLite3 ODBC Driver") == 0);
    CHECK(pGetProfileW(L"GuestExSysDsn", L"Database", L"MISSING", prof_val, 64, L"ODBC.INI") == 7);
    CHECK(wcscmp(prof_val, L"MISSING") == 0);
    CHECK(pSetConfigMode(ODBC_BOTH_DSN));

    // 6. Positive File DSN with szParentDir qualification + SQLReadFileDSNW + SQLDriverConnectW
    WCHAR parent_dir[] = L"C:\\OdbcGuest\\";
    LOCAL_ODBC_CREATE_DATASOURCE_INFOW file_info = {0};
    file_info.dwSize = sizeof(file_info);
    file_info.DSNType = LOCAL_evCreateFileDSN;
    file_info.DSNRestrictType = LOCAL_evCreateAnyDSN;
    file_info.dwCIFlags = LOCAL_DSNC_ATTEMPT_CONN;
    wcscpy(file_info.szDSNName, L"guest_sqlite");
    file_info.szParentDir = parent_dir;
    CHECK(pCreateExW(&file_info));
    CHECK(file_info.DSNType == LOCAL_evCreateFileDSN);
    CHECK(wcscmp(file_info.szDSNName, L"C:\\OdbcGuest\\guest_sqlite.dsn") == 0);

    WORD fdsn_len = 0;
    WCHAR fdsn_drv[64] = {0};
    CHECK(pReadFileDsnW(file_info.szDSNName, L"ODBC", L"DRIVER", fdsn_drv, 64, &fdsn_len));
    CHECK(wcscmp(fdsn_drv, L"SQLite3 ODBC Driver") == 0);

    CHECK(pDriverConnectW(
        dbc2,
        NULL,
        (SQLWCHAR *)L"FILEDSN=C:\\OdbcGuest\\guest_sqlite.dsn;",
        SQL_NTS,
        NULL,
        0,
        NULL,
        SQL_DRIVER_NOPROMPT
    ) == SQL_SUCCESS);
    CHECK(run_scalar_query(pAllocHandle, pFreeHandle, pExecDirectW, pFetch, pGetData, dbc2, L"SELECT 42", "42"));
    CHECK(pDisconnect(dbc2) == SQL_SUCCESS);

    // Cleanup
    CHECK(pRemoveDsnW(L"GuestExUserDsn"));
    CHECK(pRemoveDsnW(L"GuestExSysDsn"));
    CHECK(pWriteFileDsnW(file_info.szDSNName, L"ODBC", NULL, NULL));
    CHECK(pFreeHandle(SQL_HANDLE_DBC, dbc2) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_DBC, dbc1) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_ENV, env) == SQL_SUCCESS);

    puts("PASS zero_odbcmore");
    return 0;
}
