// Dynamic Win64 guest test for verified guest-local odbc32.dll retail exports:
//   CursorLibTransact       (#85)
//   ODBCInternalConnectW    (named-only)
//   ODBCQualifyFileDSNW     (#301)
//   PostComponentError      (named-only)
//   SearchStatusCode        (named-only)
//   VFreeErrors             (named-only)
//   ValidateErrorQueue      (named-only)
// Exercises positive/negative paths, unaligned guest buffers, live SQLite
// transactions, Win64 callback dispatch, guest registry/VFS File DSN
// qualification, and withheld stub presence.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <sql.h>
#include <sqlext.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

typedef struct _POST_COMPONENT_ERROR_PARAMS {
    ULONG       cbSize;
    ULONG       _pad0;
    SQLHANDLE   hHandle;
    const void *szSqlState;
    SQLINTEGER  fNativeError;
    ULONG       _pad1;
    const void *szErrorMsg;
    USHORT      idComponent;
    USHORT      wFlags;
    DWORD       fUnicode;
    SQLLEN      rowNumber;
    SQLINTEGER  colNumber;
    ULONG       _pad2;
} POST_COMPONENT_ERROR_PARAMS;

_Static_assert(sizeof(POST_COMPONENT_ERROR_PARAMS) == 0x40, "POST_COMPONENT_ERROR_PARAMS size");
_Static_assert(offsetof(POST_COMPONENT_ERROR_PARAMS, cbSize) == 0x00, "cbSize offset");
_Static_assert(offsetof(POST_COMPONENT_ERROR_PARAMS, hHandle) == 0x08, "hHandle offset");
_Static_assert(offsetof(POST_COMPONENT_ERROR_PARAMS, szSqlState) == 0x10, "szSqlState offset");
_Static_assert(offsetof(POST_COMPONENT_ERROR_PARAMS, fNativeError) == 0x18, "fNativeError offset");
_Static_assert(offsetof(POST_COMPONENT_ERROR_PARAMS, szErrorMsg) == 0x20, "szErrorMsg offset");
_Static_assert(offsetof(POST_COMPONENT_ERROR_PARAMS, idComponent) == 0x28, "idComponent offset");
_Static_assert(offsetof(POST_COMPONENT_ERROR_PARAMS, wFlags) == 0x2a, "wFlags offset");
_Static_assert(offsetof(POST_COMPONENT_ERROR_PARAMS, fUnicode) == 0x2c, "fUnicode offset");
_Static_assert(offsetof(POST_COMPONENT_ERROR_PARAMS, rowNumber) == 0x30, "rowNumber offset");
_Static_assert(offsetof(POST_COMPONENT_ERROR_PARAMS, colNumber) == 0x38, "colNumber offset");

typedef SQLRETURN (WINAPI *fn_CursorLibTransact)(SQLHENV, SQLHDBC, SQLUSMALLINT);
typedef SQLRETURN (WINAPI *fn_ODBCInternalConnectW)(
    SQLHDBC, SQLHWND, SQLWCHAR *, SQLSMALLINT, SQLWCHAR *, SQLSMALLINT, SQLSMALLINT *, SQLUSMALLINT, SQLUSMALLINT
);
typedef SQLRETURN (WINAPI *fn_ODBCQualifyFileDSNW)(LPWSTR);
typedef VOID      (WINAPI *fn_PostComponentError)(const POST_COMPONENT_ERROR_PARAMS *);
typedef BOOL      (WINAPI *fn_SearchStatusCode)(SQLHANDLE, LPCWSTR);
typedef VOID      (WINAPI *fn_VFreeErrors)(SQLHANDLE);
typedef BOOL      (WINAPI *fn_ValidateStateCallback)(LPCWSTR);
typedef BOOL      (WINAPI *fn_ValidateErrorQueue)(SQLHANDLE, fn_ValidateStateCallback);

typedef LONG (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD
);
typedef LONG (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

static const WCHAR kOdbcFileDsnSubkey[] = L"SOFTWARE\\ODBC\\ODBC.INI\\ODBC File DSN";
static const WCHAR kDefaultDsnDirVal[] = L"DefaultDSNDir";

static int g_validate_calls = 0;
static WCHAR g_seen_states[4][8];

static BOOL WINAPI cb_accept_all(LPCWSTR sqlstate) {
    if (!sqlstate) return FALSE;
    if (g_validate_calls < 4) {
        wcsncpy(g_seen_states[g_validate_calls], sqlstate, 7);
        g_seen_states[g_validate_calls][7] = 0;
    }
    g_validate_calls++;
    return TRUE;
}

static BOOL WINAPI cb_reject_01004(LPCWSTR sqlstate) {
    g_validate_calls++;
    if (sqlstate && _wcsicmp(sqlstate, L"01004") == 0) {
        return FALSE;
    }
    return TRUE;
}

typedef struct _SavedRegStr {
    HKEY root;
    BOOL had_value;
    WCHAR value[MAX_PATH];
} SavedRegStr;

static void reg_capture(
    fn_RegOpenKeyExW pOpen,
    fn_RegQueryValueExW pQuery,
    fn_RegCloseKey pClose,
    HKEY root,
    SavedRegStr *out
) {
    memset(out, 0, sizeof(*out));
    out->root = root;
    HKEY hk = NULL;
    if (pOpen(root, kOdbcFileDsnSubkey, 0, KEY_QUERY_VALUE, &hk) == ERROR_SUCCESS) {
        DWORD ty = 0;
        DWORD cb = (DWORD)sizeof(out->value);
        if (pQuery(hk, kDefaultDsnDirVal, NULL, &ty, (LPBYTE)out->value, &cb) == ERROR_SUCCESS &&
            (ty == REG_SZ || ty == REG_EXPAND_SZ)) {
            out->value[MAX_PATH - 1] = 0;
            out->had_value = TRUE;
        }
        pClose(hk);
    }
}

static int reg_set_str(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    HKEY root,
    LPCWSTR val
) {
    HKEY hk = NULL;
    if (pCreate(root, kOdbcFileDsnSubkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk, NULL) != ERROR_SUCCESS) {
        return 0;
    }
    DWORD cb = (DWORD)((wcslen(val) + 1) * sizeof(WCHAR));
    LONG rc = pSet(hk, kDefaultDsnDirVal, 0, REG_SZ, (const BYTE *)val, cb);
    pClose(hk);
    return rc == ERROR_SUCCESS;
}

static void reg_delete_val(
    fn_RegOpenKeyExW pOpen,
    fn_RegDeleteValueW pDelete,
    fn_RegCloseKey pClose,
    HKEY root
) {
    HKEY hk = NULL;
    if (pOpen(root, kOdbcFileDsnSubkey, 0, KEY_SET_VALUE, &hk) == ERROR_SUCCESS) {
        pDelete(hk, kDefaultDsnDirVal);
        pClose(hk);
    }
}

static void reg_restore(
    fn_RegCreateKeyExW pCreate,
    fn_RegOpenKeyExW pOpen,
    fn_RegSetValueExW pSet,
    fn_RegDeleteValueW pDelete,
    fn_RegCloseKey pClose,
    const SavedRegStr *saved
) {
    if (saved->had_value) {
        reg_set_str(pCreate, pSet, pClose, saved->root, saved->value);
    } else {
        reg_delete_val(pOpen, pDelete, pClose, saved->root);
    }
}

static int query_scalar_str(
    __typeof__(&SQLAllocHandle) pAllocHandle,
    __typeof__(&SQLFreeHandle) pFreeHandle,
    __typeof__(&SQLExecDirectW) pExecDirectW,
    __typeof__(&SQLFetch) pFetch,
    __typeof__(&SQLGetData) pGetData,
    SQLHDBC dbc,
    const WCHAR *sql,
    const char *expected
) {
    SQLHSTMT stmt = NULL;
    if (pAllocHandle(SQL_HANDLE_STMT, dbc, &stmt) != SQL_SUCCESS) return 0;
    if (pExecDirectW(stmt, (SQLWCHAR *)sql, SQL_NTS) != SQL_SUCCESS) {
        pFreeHandle(SQL_HANDLE_STMT, stmt);
        return 0;
    }
    if (pFetch(stmt) != SQL_SUCCESS) {
        pFreeHandle(SQL_HANDLE_STMT, stmt);
        return 0;
    }
    char out[64] = {0};
    SQLLEN ind = 0;
    SQLRETURN rc = pGetData(stmt, 1, SQL_C_CHAR, out, (SQLLEN)sizeof(out), &ind);
    pFreeHandle(SQL_HANDLE_STMT, stmt);
    return rc == SQL_SUCCESS && ind == (SQLLEN)strlen(expected) && strcmp(out, expected) == 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE odbc = LoadLibraryW(L"odbc32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && odbc != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(odbc) && is_port_builtin(adv));

    GET(odbc, fn_CursorLibTransact, CursorLibTransact);
    GET(odbc, fn_ODBCInternalConnectW, ODBCInternalConnectW);
    GET(odbc, fn_ODBCQualifyFileDSNW, ODBCQualifyFileDSNW);
    GET(odbc, fn_PostComponentError, PostComponentError);
    GET(odbc, fn_SearchStatusCode, SearchStatusCode);
    GET(odbc, fn_VFreeErrors, VFreeErrors);
    GET(odbc, fn_ValidateErrorQueue, ValidateErrorQueue);

    CHECK((void *)GetProcAddress(odbc, MAKEINTRESOURCEA(85)) == (void *)pCursorLibTransact);
    CHECK((void *)GetProcAddress(odbc, MAKEINTRESOURCEA(301)) == (void *)pODBCQualifyFileDSNW);

    /* Withheld exports resolve to distinct exception thunks (never invoked). */
    const char *withheld_names[] = {
        "CursorLibLockDbc",
        "CursorLibLockDesc",
        "CursorLibLockStmt",
        "ODBCSharedPerfMon",
        "ODBCSharedVSFlag",
        "VRetrieveDriverErrorsRowCol",
    };
    for (size_t i = 0; i < sizeof(withheld_names) / sizeof(withheld_names[0]); i++) {
        FARPROC fp = GetProcAddress(odbc, withheld_names[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pCursorLibTransact);
        CHECK((void *)fp != (void *)pODBCInternalConnectW);
        CHECK((void *)fp != (void *)pODBCQualifyFileDSNW);
        CHECK((void *)fp != (void *)pPostComponentError);
        CHECK((void *)fp != (void *)pSearchStatusCode);
        CHECK((void *)fp != (void *)pVFreeErrors);
        CHECK((void *)fp != (void *)pValidateErrorQueue);
    }

    __typeof__(&SQLAllocHandle) pAllocHandle = (void *)GetProcAddress(odbc, "SQLAllocHandle");
    __typeof__(&SQLFreeHandle) pFreeHandle = (void *)GetProcAddress(odbc, "SQLFreeHandle");
    __typeof__(&SQLSetEnvAttr) pSetEnvAttr = (void *)GetProcAddress(odbc, "SQLSetEnvAttr");
    __typeof__(&SQLSetConnectAttrA) pSetConnAttrA = (void *)GetProcAddress(odbc, "SQLSetConnectAttrA");
    __typeof__(&SQLDisconnect) pDisconnect = (void *)GetProcAddress(odbc, "SQLDisconnect");
    __typeof__(&SQLExecDirectW) pExecDirectW = (void *)GetProcAddress(odbc, "SQLExecDirectW");
    __typeof__(&SQLFetch) pFetch = (void *)GetProcAddress(odbc, "SQLFetch");
    __typeof__(&SQLGetData) pGetData = (void *)GetProcAddress(odbc, "SQLGetData");
    __typeof__(&SQLGetDiagRecW) pGetDiagRecW = (void *)GetProcAddress(odbc, "SQLGetDiagRecW");
    __typeof__(&SQLGetDiagFieldW) pGetDiagFieldW = (void *)GetProcAddress(odbc, "SQLGetDiagFieldW");
    CHECK(pAllocHandle && pFreeHandle && pSetEnvAttr && pSetConnAttrA && pDisconnect);
    CHECK(pExecDirectW && pFetch && pGetData && pGetDiagRecW && pGetDiagFieldW);

    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegOpenKeyExW, RegOpenKeyExW);
    GET(adv, fn_RegQueryValueExW, RegQueryValueExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegDeleteValueW, RegDeleteValueW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    /* --------------------------------------------------------------------- */
    /* 1. ODBCQualifyFileDSNW (positive + negative + unaligned buffer)       */
    /* --------------------------------------------------------------------- */
    SavedRegStr saved_hkcu, saved_hklm;
    reg_capture(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey, HKEY_CURRENT_USER, &saved_hkcu);
    reg_capture(pRegOpenKeyExW, pRegQueryValueExW, pRegCloseKey, HKEY_LOCAL_MACHINE, &saved_hklm);

    WCHAR temp_root[MAX_PATH] = {0};
    DWORD temp_len = GetTempPathW(MAX_PATH, temp_root);
    CHECK(temp_len > 0 && temp_len < 120);
    if (temp_root[temp_len - 1] == L'\\') {
        temp_root[temp_len - 1] = 0;
    }

    WCHAR base_dir[MAX_PATH] = {0};
    WCHAR user_dir[MAX_PATH] = {0};
    WCHAR nested_dir[MAX_PATH] = {0};
    WCHAR mach_dir[MAX_PATH] = {0};
    swprintf(base_dir, MAX_PATH, L"%ls\\odbc_retail_%lu", temp_root, (unsigned long)GetCurrentProcessId());
    swprintf(user_dir, MAX_PATH, L"%ls\\user", base_dir);
    swprintf(nested_dir, MAX_PATH, L"%ls\\nested", user_dir);
    swprintf(mach_dir, MAX_PATH, L"%ls\\machine", base_dir);

    CHECK(reg_set_str(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, HKEY_CURRENT_USER, nested_dir));
    CHECK(reg_set_str(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, HKEY_LOCAL_MACHINE, mach_dir));

    /* Unaligned MAX_PATH WCHAR buffer: auto-creates nested dir and appends .dsn. */
    BYTE raw_dsn[MAX_PATH * sizeof(WCHAR) + 8];
    memset(raw_dsn, 0xAA, sizeof(raw_dsn));
    WCHAR *unaligned_dsn = (WCHAR *)(void *)(raw_dsn + 1);
    const WCHAR bare_name[] = L"app_db";
    memcpy(unaligned_dsn, bare_name, sizeof(bare_name));
    CHECK(pODBCQualifyFileDSNW(unaligned_dsn) == SQL_SUCCESS);
    CHECK(raw_dsn[0] == 0xAA);

    WCHAR got_path[MAX_PATH] = {0};
    memcpy(got_path, unaligned_dsn, sizeof(got_path));
    WCHAR expect_user[MAX_PATH] = {0};
    swprintf(expect_user, MAX_PATH, L"%ls\\app_db.dsn", nested_dir);
    CHECK(wcscmp(got_path, expect_user) == 0);
    DWORD attrs = GetFileAttributesW(nested_dir);
    CHECK(attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0);

    /* Case-insensitive .DSN suffix is not duplicated. */
    WCHAR upper_buf[MAX_PATH] = {0};
    wcscpy(upper_buf, L"REPORT.DSN");
    CHECK(pODBCQualifyFileDSNW(upper_buf) == SQL_SUCCESS);
    WCHAR expect_upper[MAX_PATH] = {0};
    swprintf(expect_upper, MAX_PATH, L"%ls\\REPORT.DSN", nested_dir);
    CHECK(wcscmp(upper_buf, expect_upper) == 0);

    /* Paths with drive or directory separator bypass DefaultDSNDir. */
    WCHAR rel_buf[MAX_PATH] = {0};
    wcscpy(rel_buf, L"sub\\local");
    CHECK(pODBCQualifyFileDSNW(rel_buf) == SQL_SUCCESS);
    CHECK(wcscmp(rel_buf, L"sub\\local.dsn") == 0);

    WCHAR drv_buf[MAX_PATH] = {0};
    wcscpy(drv_buf, L"D:already.dsn");
    CHECK(pODBCQualifyFileDSNW(drv_buf) == SQL_SUCCESS);
    CHECK(wcscmp(drv_buf, L"D:already.dsn") == 0);

    /* HKLM fallback when HKCU value is deleted. */
    reg_delete_val(pRegOpenKeyExW, pRegDeleteValueW, pRegCloseKey, HKEY_CURRENT_USER);
    WCHAR hklm_buf[MAX_PATH] = {0};
    wcscpy(hklm_buf, L"shared");
    CHECK(pODBCQualifyFileDSNW(hklm_buf) == SQL_SUCCESS);
    WCHAR expect_mach[MAX_PATH] = {0};
    swprintf(expect_mach, MAX_PATH, L"%ls\\shared.dsn", mach_dir);
    CHECK(wcscmp(hklm_buf, expect_mach) == 0);

    /* Fallback without HKCU or HKLM resolves to a qualified guest path ending in \shared.dsn. */
    reg_delete_val(pRegOpenKeyExW, pRegDeleteValueW, pRegCloseKey, HKEY_LOCAL_MACHINE);
    WCHAR fb_buf[MAX_PATH] = {0};
    wcscpy(fb_buf, L"shared");
    CHECK(pODBCQualifyFileDSNW(fb_buf) == SQL_SUCCESS);
    size_t fb_len = wcslen(fb_buf);
    CHECK(fb_len > 11 && wcscmp(fb_buf + fb_len - 11, L"\\shared.dsn") == 0);

    /* Negative: NULL, unterminated, >= 256 stem, and qualified path overflow (>= 260). */
    CHECK(pODBCQualifyFileDSNW(NULL) == SQL_ERROR);

    WCHAR unterminated[MAX_PATH];
    for (int i = 0; i < MAX_PATH; i++) unterminated[i] = L'a';
    CHECK(pODBCQualifyFileDSNW(unterminated) == SQL_ERROR);

    WCHAR long_stem[MAX_PATH];
    memset(long_stem, 0, sizeof(long_stem));
    for (int i = 0; i < 256; i++) long_stem[i] = L'x';
    CHECK(pODBCQualifyFileDSNW(long_stem) == SQL_ERROR);

    CHECK(reg_set_str(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey, HKEY_CURRENT_USER, nested_dir));
    WCHAR long_qual[MAX_PATH];
    WCHAR long_qual_copy[MAX_PATH];
    memset(long_qual, 0, sizeof(long_qual));
    for (int i = 0; i < 245; i++) long_qual[i] = L'q';
    memcpy(long_qual_copy, long_qual, sizeof(long_qual));
    CHECK(pODBCQualifyFileDSNW(long_qual) == SQL_ERROR);
    CHECK(memcmp(long_qual, long_qual_copy, sizeof(long_qual)) == 0);

    /* Restore registry and remove temporary test directories. */
    reg_restore(pRegCreateKeyExW, pRegOpenKeyExW, pRegSetValueExW, pRegDeleteValueW, pRegCloseKey, &saved_hkcu);
    reg_restore(pRegCreateKeyExW, pRegOpenKeyExW, pRegSetValueExW, pRegDeleteValueW, pRegCloseKey, &saved_hklm);
    RemoveDirectoryW(nested_dir);
    RemoveDirectoryW(user_dir);
    RemoveDirectoryW(mach_dir);
    RemoveDirectoryW(base_dir);

    /* --------------------------------------------------------------------- */
    /* 2. ODBCInternalConnectW & CursorLibTransact on live SQLite driver     */
    /* --------------------------------------------------------------------- */
    SQLHENV env = NULL;
    SQLHDBC dbc = NULL;
    CHECK(pAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &env) == SQL_SUCCESS);
    CHECK(pSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, (SQLPOINTER)SQL_OV_ODBC3, 0) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_DBC, env, &dbc) == SQL_SUCCESS);

    WCHAR conn_in[] = L"DRIVER={SQLite3 ODBC Driver};DATABASE=:memory:;";
    WCHAR conn_out[256] = {0};
    BYTE raw_len[8];
    memset(raw_len, 0xCC, sizeof(raw_len));
    SQLSMALLINT *unaligned_len = (SQLSMALLINT *)(void *)(raw_len + 1);

    /* Negative: fOption >= 2 rejected; NULL handle returns SQL_INVALID_HANDLE. */
    CHECK(pODBCInternalConnectW(
        dbc, NULL, conn_in, SQL_NTS, conn_out, 256, unaligned_len, SQL_DRIVER_NOPROMPT, 2
    ) == SQL_ERROR);
    CHECK(pODBCInternalConnectW(
        dbc, NULL, conn_in, SQL_NTS, conn_out, 256, unaligned_len, SQL_DRIVER_NOPROMPT, 0xFFFF
    ) == SQL_ERROR);
    CHECK(pODBCInternalConnectW(
        NULL, NULL, conn_in, SQL_NTS, NULL, 0, NULL, SQL_DRIVER_NOPROMPT, 0
    ) == SQL_INVALID_HANDLE);

    /* Negative: CursorLibTransact on unconnected DBC posts 08003 and returns SQL_ERROR. */
    CHECK(pCursorLibTransact(env, dbc, SQL_COMMIT) == SQL_ERROR);
    CHECK(pSearchStatusCode(dbc, L"08003") == TRUE);

    /* Positive: fOption == 0 connects and returns full connection string + unaligned length. */
    CHECK(pODBCInternalConnectW(
        dbc, NULL, conn_in, SQL_NTS, conn_out, 256, unaligned_len, SQL_DRIVER_NOPROMPT, 0
    ) == SQL_SUCCESS);
    SQLSMALLINT out_len = 0;
    memcpy(&out_len, unaligned_len, sizeof(out_len));
    CHECK(out_len == (SQLSMALLINT)wcslen(conn_out) && raw_len[0] == 0xCC);
    CHECK(query_scalar_str(pAllocHandle, pFreeHandle, pExecDirectW, pFetch, pGetData, dbc, L"SELECT 42", "42"));

    /* Live SQLite transaction commit & rollback via CursorLibTransact. */
    CHECK(pSetConnAttrA(dbc, SQL_ATTR_AUTOCOMMIT, (SQLPOINTER)SQL_AUTOCOMMIT_OFF, 0) == SQL_SUCCESS);
    SQLHSTMT stmt = NULL;
    CHECK(pAllocHandle(SQL_HANDLE_STMT, dbc, &stmt) == SQL_SUCCESS);
    CHECK(pExecDirectW(stmt, (SQLWCHAR *)L"CREATE TABLE t (x INT)", SQL_NTS) == SQL_SUCCESS);
    CHECK(pCursorLibTransact(env, dbc, SQL_COMMIT) == SQL_SUCCESS);

    CHECK(pExecDirectW(stmt, (SQLWCHAR *)L"INSERT INTO t VALUES (10)", SQL_NTS) == SQL_SUCCESS);
    CHECK(pCursorLibTransact(NULL, dbc, SQL_ROLLBACK) == SQL_SUCCESS);
    CHECK(query_scalar_str(pAllocHandle, pFreeHandle, pExecDirectW, pFetch, pGetData, dbc, L"SELECT COUNT(*) FROM t", "0"));

    CHECK(pExecDirectW(stmt, (SQLWCHAR *)L"INSERT INTO t VALUES (20)", SQL_NTS) == SQL_SUCCESS);
    CHECK(pCursorLibTransact(env, dbc, SQL_COMMIT) == SQL_SUCCESS);
    CHECK(query_scalar_str(pAllocHandle, pFreeHandle, pExecDirectW, pFetch, pGetData, dbc, L"SELECT COUNT(*) FROM t", "1"));

    /* Negative CursorLibTransact handle/type validation. */
    CHECK(pCursorLibTransact(NULL, NULL, SQL_COMMIT) == SQL_INVALID_HANDLE);
    CHECK(pCursorLibTransact(env, NULL, SQL_COMMIT) == SQL_INVALID_HANDLE);
    CHECK(pCursorLibTransact((SQLHENV)dbc, dbc, SQL_COMMIT) == SQL_INVALID_HANDLE);
    CHECK(pCursorLibTransact(env, (SQLHDBC)env, SQL_COMMIT) == SQL_INVALID_HANDLE);
    CHECK(pCursorLibTransact(env, dbc, 99) == SQL_ERROR);
    CHECK(pSearchStatusCode(dbc, L"HY012") == TRUE);

    /* --------------------------------------------------------------------- */
    /* 3. PostComponentError / SearchStatusCode / ValidateErrorQueue / VFree */
    /* --------------------------------------------------------------------- */
    /* Negative checks: NULL, truncated cbSize, bogus handle. */
    pPostComponentError(NULL);
    POST_COMPONENT_ERROR_PARAMS bad_params;
    memset(&bad_params, 0, sizeof(bad_params));
    bad_params.cbSize = 16;
    bad_params.hHandle = stmt;
    bad_params.szSqlState = L"HY000";
    bad_params.szErrorMsg = L"ignored";
    bad_params.fUnicode = 1;
    pPostComponentError(&bad_params);
    CHECK(pSearchStatusCode(stmt, L"HY000") == FALSE);
    CHECK(pSearchStatusCode(NULL, L"HY000") == FALSE);
    CHECK(pSearchStatusCode(stmt, NULL) == FALSE);
    CHECK(pValidateErrorQueue(NULL, cb_accept_all) == FALSE);
    CHECK(pValidateErrorQueue(stmt, NULL) == FALSE);
    pVFreeErrors(NULL);

    /* Positive: post Unicode error via unaligned struct + ANSI warning error. */
    POST_COMPONENT_ERROR_PARAMS p_wide;
    memset(&p_wide, 0, sizeof(p_wide));
    p_wide.cbSize = sizeof(p_wide);
    p_wide.hHandle = stmt;
    p_wide.szSqlState = L"42S02";
    p_wide.fNativeError = 1234;
    p_wide.szErrorMsg = L"Missing table";
    p_wide.idComponent = 0x881;
    p_wide.wFlags = 0x8300;
    p_wide.fUnicode = 1;
    p_wide.rowNumber = 7;
    p_wide.colNumber = 3;

    BYTE raw_err[sizeof(POST_COMPONENT_ERROR_PARAMS) + 4];
    memset(raw_err, 0x55, sizeof(raw_err));
    memcpy(raw_err + 1, &p_wide, sizeof(p_wide));
    pPostComponentError((const POST_COMPONENT_ERROR_PARAMS *)(void *)(raw_err + 1));

    POST_COMPONENT_ERROR_PARAMS p_ansi;
    memset(&p_ansi, 0, sizeof(p_ansi));
    p_ansi.cbSize = sizeof(p_ansi);
    p_ansi.hHandle = stmt;
    p_ansi.szSqlState = "01004";
    p_ansi.fNativeError = 55;
    p_ansi.szErrorMsg = "Truncated";
    p_ansi.idComponent = 0x880;
    p_ansi.wFlags = 0x8300;
    p_ansi.fUnicode = 0;
    p_ansi.rowNumber = -2;
    p_ansi.colNumber = -2;
    pPostComponentError(&p_ansi);

    /* Cross-check via standard ODBC diagnostic queries. */
    SQLINTEGER diag_num = 0;
    CHECK(pGetDiagFieldW(SQL_HANDLE_STMT, stmt, 0, SQL_DIAG_NUMBER, &diag_num, 0, NULL) == SQL_SUCCESS);
    CHECK(diag_num == 2);

    SQLWCHAR st_buf[8] = {0};
    SQLINTEGER native_err = 0;
    SQLWCHAR msg_buf[64] = {0};
    SQLSMALLINT msg_len = 0;
    CHECK(pGetDiagRecW(SQL_HANDLE_STMT, stmt, 1, st_buf, &native_err, msg_buf, 64, &msg_len) == SQL_SUCCESS);
    CHECK(wcscmp(st_buf, L"42S02") == 0 && native_err == 1234 && wcscmp(msg_buf, L"Missing table") == 0);

    SQLLEN row_num = 0;
    SQLINTEGER col_num = 0;
    CHECK(pGetDiagFieldW(SQL_HANDLE_STMT, stmt, 1, SQL_DIAG_ROW_NUMBER, &row_num, 0, NULL) == SQL_SUCCESS);
    CHECK(pGetDiagFieldW(SQL_HANDLE_STMT, stmt, 1, SQL_DIAG_COLUMN_NUMBER, &col_num, 0, NULL) == SQL_SUCCESS);
    CHECK(row_num == 7 && col_num == 3);

    /* Case-insensitive SearchStatusCode. */
    CHECK(pSearchStatusCode(stmt, L"42s02") == TRUE);
    CHECK(pSearchStatusCode(stmt, L"01004") == TRUE);
    CHECK(pSearchStatusCode(stmt, L"HY000") == FALSE);

    /* ValidateErrorQueue invokes Win64 callback for each queued state and short-circuits on FALSE. */
    g_validate_calls = 0;
    memset(g_seen_states, 0, sizeof(g_seen_states));
    CHECK(pValidateErrorQueue(stmt, cb_accept_all) == TRUE);
    CHECK(g_validate_calls == 2);
    CHECK(wcscmp(g_seen_states[0], L"42S02") == 0);
    CHECK(wcscmp(g_seen_states[1], L"01004") == 0);

    g_validate_calls = 0;
    CHECK(pValidateErrorQueue(stmt, cb_reject_01004) == FALSE);
    CHECK(g_validate_calls == 2);

    /* VFreeErrors empties the diagnostic queue. */
    pVFreeErrors(stmt);
    CHECK(pGetDiagRecW(SQL_HANDLE_STMT, stmt, 1, st_buf, &native_err, msg_buf, 64, &msg_len) == SQL_NO_DATA);
    CHECK(pSearchStatusCode(stmt, L"42S02") == FALSE);
    g_validate_calls = 0;
    CHECK(pValidateErrorQueue(stmt, cb_accept_all) == TRUE);
    CHECK(g_validate_calls == 0);

    CHECK(pFreeHandle(SQL_HANDLE_STMT, stmt) == SQL_SUCCESS);
    CHECK(pSetConnAttrA(dbc, SQL_ATTR_AUTOCOMMIT, (SQLPOINTER)SQL_AUTOCOMMIT_ON, 0) == SQL_SUCCESS);
    CHECK(pDisconnect(dbc) == SQL_SUCCESS);

    /* Positive: fOption == 1 connects cleanly after disconnect. */
    CHECK(pODBCInternalConnectW(
        dbc, NULL, conn_in, SQL_NTS, NULL, 0, NULL, SQL_DRIVER_NOPROMPT, 1
    ) == SQL_SUCCESS);
    CHECK(query_scalar_str(pAllocHandle, pFreeHandle, pExecDirectW, pFetch, pGetData, dbc, L"SELECT 7", "7"));
    CHECK(pDisconnect(dbc) == SQL_SUCCESS);

    CHECK(pFreeHandle(SQL_HANDLE_DBC, dbc) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_ENV, env) == SQL_SUCCESS);
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(odbc));
    puts("PASS zero_odbc32_retail");
    return 0;
}
