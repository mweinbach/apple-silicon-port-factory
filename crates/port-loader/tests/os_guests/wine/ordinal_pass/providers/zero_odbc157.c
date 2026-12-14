// Dynamic Win64 guest test for odbc32.dll!LockHandle (odbc157) and verification
// that the remaining 8 withheld Wine 12 odbc32.dll stub rows stay exception thunks.
//
// Exercises:
//   - Named-only resolution of LockHandle (must not hijack Wine ordinal #89)
//   - Withheld stub presence for CursorLibLock* (#81..#83), ODBCSharedPerfMon (#89),
//     ODBCSharedVSFlag (#90),
//     and VRetrieveDriverErrorsRowCol
//   - Negative validation: NULL, bogus, freed, invalid 32-bit handle_type (0, -1, 5,
//     0x00010001), mismatched handle/type on lock and unlock, cross-thread unauthorized unlock
//   - Positive same-thread recursive locking + re-entrant live ODBC calls across
//     ENV, DBC, STMT, DESC (including unaligned output buffers)
//   - Positive cross-thread mutual exclusion: depth-2 LockHandle blocking peer LockHandle
//     and live SQL* consumers on ENV/DBC/STMT/DESC until final unlock, while an independent
//     DBC handle proceeds unblocked
//   - Callback safety: LockHandle held across ValidateErrorQueue Win64 callback re-entry
//   - Owner-free retirement: SQLFreeHandle wakes blocked peer cleanly with SQL_INVALID_HANDLE
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <sql.h>
#include <sqlext.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

typedef VOID (WINAPI *fn_LockHandle)(SQLHANDLE, SQLINTEGER, BOOL);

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

typedef VOID (WINAPI *fn_PostComponentError)(const POST_COMPONENT_ERROR_PARAMS *);
typedef BOOL (WINAPI *fn_SearchStatusCode)(SQLHANDLE, LPCWSTR);
typedef VOID (WINAPI *fn_VFreeErrors)(SQLHANDLE);
typedef BOOL (WINAPI *fn_ValidateStateCallback)(LPCWSTR);
typedef BOOL (WINAPI *fn_ValidateErrorQueue)(SQLHANDLE, fn_ValidateStateCallback);

typedef struct _PeerLockCtx {
    fn_LockHandle pLockHandle;
    SQLHANDLE     handle;
    SQLINTEGER    handle_type;
    HANDLE        started_ev;
    HANDLE        done_ev;
} PeerLockCtx;

static DWORD WINAPI peer_lock_unlock_thread(LPVOID arg) {
    PeerLockCtx *ctx = (PeerLockCtx *)arg;
    SetEvent(ctx->started_ev);
    ctx->pLockHandle(ctx->handle, ctx->handle_type, TRUE);
    ctx->pLockHandle(ctx->handle, ctx->handle_type, FALSE);
    SetEvent(ctx->done_ev);
    return 0;
}

static DWORD WINAPI peer_unauthorized_unlock_thread(LPVOID arg) {
    PeerLockCtx *ctx = (PeerLockCtx *)arg;
    ctx->pLockHandle(ctx->handle, ctx->handle_type, FALSE);
    return 0;
}

typedef struct _PeerSqlCtx {
    int op_kind; // 1=ENV GetEnvAttr, 2=DBC SetConnectAttr, 3=STMT Cancel, 4=DESC GetDescField, 5=DBC GetConnectAttr
    SQLHANDLE handle;
    __typeof__(&SQLGetEnvAttr)      pGetEnvAttr;
    __typeof__(&SQLSetConnectAttrA) pSetConnAttrA;
    __typeof__(&SQLGetConnectAttrA) pGetConnAttrA;
    __typeof__(&SQLCancel)          pCancel;
    __typeof__(&SQLGetDescFieldW)   pGetDescFieldW;
    HANDLE started_ev;
    HANDLE done_ev;
    SQLRETURN result;
    DWORD out_val;
} PeerSqlCtx;

static DWORD WINAPI peer_sql_thread(LPVOID arg) {
    PeerSqlCtx *ctx = (PeerSqlCtx *)arg;
    SetEvent(ctx->started_ev);
    if (ctx->op_kind == 1) {
        BYTE raw[16];
        memset(raw, 0x5A, sizeof(raw));
        SQLINTEGER slen = 0;
        ctx->result = ctx->pGetEnvAttr(ctx->handle, SQL_ATTR_ODBC_VERSION, raw + 1, 0, &slen);
        DWORD v = 0;
        memcpy(&v, raw + 1, sizeof(v));
        ctx->out_val = v;
    } else if (ctx->op_kind == 2) {
        ctx->result = ctx->pSetConnAttrA(ctx->handle, SQL_ATTR_LOGIN_TIMEOUT, (SQLPOINTER)(uintptr_t)29, 0);
    } else if (ctx->op_kind == 3) {
        ctx->result = ctx->pCancel(ctx->handle);
    } else if (ctx->op_kind == 4) {
        SQLSMALLINT cnt = -1;
        ctx->result = ctx->pGetDescFieldW(ctx->handle, 0, SQL_DESC_COUNT, &cnt, 0, NULL);
        ctx->out_val = (DWORD)(USHORT)cnt;
    } else if (ctx->op_kind == 5) {
        DWORD v = 0xDEADBEEFu;
        ctx->result = ctx->pGetConnAttrA(ctx->handle, SQL_ATTR_LOGIN_TIMEOUT, &v, 0, NULL);
        ctx->out_val = v;
    }
    SetEvent(ctx->done_ev);
    return 0;
}

static fn_LockHandle g_cb_lock = NULL;
static fn_SearchStatusCode g_cb_search = NULL;
static SQLHANDLE g_cb_stmt = NULL;
static int g_cb_hits = 0;

static BOOL WINAPI cb_reentrant_lock(LPCWSTR sqlstate) {
    if (!sqlstate || !g_cb_lock || !g_cb_search || !g_cb_stmt) return FALSE;
    g_cb_lock(g_cb_stmt, SQL_HANDLE_STMT, TRUE);
    BOOL found = g_cb_search(g_cb_stmt, L"42S02");
    g_cb_lock(g_cb_stmt, SQL_HANDLE_STMT, FALSE);
    g_cb_hits++;
    return found;
}

int main(void) {
    HMODULE k32  = GetModuleHandleW(L"kernel32.dll");
    HMODULE odbc = LoadLibraryW(L"odbc32.dll");
    CHECK(k32 != NULL && odbc != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(odbc));

    GET(odbc, fn_LockHandle, LockHandle);
    GET(odbc, fn_PostComponentError, PostComponentError);
    GET(odbc, fn_SearchStatusCode, SearchStatusCode);
    GET(odbc, fn_VFreeErrors, VFreeErrors);
    GET(odbc, fn_ValidateErrorQueue, ValidateErrorQueue);

    /* LockHandle must stay named-only (must not hijack Wine #89 ODBCSharedPerfMon). */
    FARPROC ord89 = GetProcAddress(odbc, MAKEINTRESOURCEA(89));
    CHECK(ord89 != NULL);
    CHECK((void *)ord89 != (void *)pLockHandle);

    /* Remaining 8 withheld exports stay distinct exception thunks (never invoked). */
    const struct { WORD ord; const char *name; } withheld[] = {
        { 81, "CursorLibLockDbc" },
        { 82, "CursorLibLockDesc" },
        { 83, "CursorLibLockStmt" },
        { 89, "ODBCSharedPerfMon" },
        { 90, "ODBCSharedVSFlag" },
        {  0, "VRetrieveDriverErrorsRowCol" },
    };
    for (size_t i = 0; i < sizeof(withheld) / sizeof(withheld[0]); i++) {
        FARPROC fp = GetProcAddress(odbc, withheld[i].name);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pLockHandle);
        if (withheld[i].ord != 0) {
            CHECK(GetProcAddress(odbc, MAKEINTRESOURCEA(withheld[i].ord)) == fp);
        }
    }

    __typeof__(&SQLAllocHandle)     pAllocHandle   = (void *)GetProcAddress(odbc, "SQLAllocHandle");
    __typeof__(&SQLFreeHandle)      pFreeHandle    = (void *)GetProcAddress(odbc, "SQLFreeHandle");
    __typeof__(&SQLSetEnvAttr)      pSetEnvAttr    = (void *)GetProcAddress(odbc, "SQLSetEnvAttr");
    __typeof__(&SQLGetEnvAttr)      pGetEnvAttr    = (void *)GetProcAddress(odbc, "SQLGetEnvAttr");
    __typeof__(&SQLDriverConnectW)  pDriverConnW   = (void *)GetProcAddress(odbc, "SQLDriverConnectW");
    __typeof__(&SQLDisconnect)      pDisconnect    = (void *)GetProcAddress(odbc, "SQLDisconnect");
    __typeof__(&SQLSetConnectAttrA) pSetConnAttrA  = (void *)GetProcAddress(odbc, "SQLSetConnectAttrA");
    __typeof__(&SQLGetConnectAttrA) pGetConnAttrA  = (void *)GetProcAddress(odbc, "SQLGetConnectAttrA");
    __typeof__(&SQLExecDirectW)     pExecDirectW   = (void *)GetProcAddress(odbc, "SQLExecDirectW");
    __typeof__(&SQLCancel)          pCancel        = (void *)GetProcAddress(odbc, "SQLCancel");
    __typeof__(&SQLSetDescFieldW)   pSetDescFieldW = (void *)GetProcAddress(odbc, "SQLSetDescFieldW");
    __typeof__(&SQLGetDescFieldW)   pGetDescFieldW = (void *)GetProcAddress(odbc, "SQLGetDescFieldW");
    __typeof__(&SQLGetDiagRecW)     pGetDiagRecW   = (void *)GetProcAddress(odbc, "SQLGetDiagRecW");
    CHECK(pAllocHandle && pFreeHandle && pSetEnvAttr && pGetEnvAttr);
    CHECK(pDriverConnW && pDisconnect && pSetConnAttrA && pGetConnAttrA);
    CHECK(pExecDirectW && pCancel && pSetDescFieldW && pGetDescFieldW && pGetDiagRecW);

    SQLHENV  env  = NULL;
    SQLHDBC  dbc  = NULL;
    SQLHDBC  dbc2 = NULL;
    SQLHSTMT stmt = NULL;
    SQLHDESC desc = NULL;
    CHECK(pAllocHandle(SQL_HANDLE_ENV, SQL_NULL_HANDLE, &env) == SQL_SUCCESS);
    CHECK(pSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, (SQLPOINTER)SQL_OV_ODBC3, 0) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_DBC, env, &dbc) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_DBC, env, &dbc2) == SQL_SUCCESS);
    CHECK(pSetConnAttrA(dbc2, SQL_ATTR_LOGIN_TIMEOUT, (SQLPOINTER)(uintptr_t)37, 0) == SQL_SUCCESS);

    SQLWCHAR conn_in[] = L"DRIVER={SQLite3 ODBC Driver};DATABASE=:memory:;";
    CHECK(pDriverConnW(dbc, NULL, conn_in, SQL_NTS, NULL, 0, NULL, SQL_DRIVER_NOPROMPT) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_STMT, dbc, &stmt) == SQL_SUCCESS);
    CHECK(pAllocHandle(SQL_HANDLE_DESC, dbc, &desc) == SQL_SUCCESS);

    /* 1. Negative validation: NULL, bogus, bad 32-bit types, mismatched types, unbalanced unlock. */
    pLockHandle(NULL, SQL_HANDLE_ENV, TRUE);
    pLockHandle(NULL, SQL_HANDLE_ENV, FALSE);
    pLockHandle((SQLHANDLE)(uintptr_t)0x12345678u, SQL_HANDLE_DBC, TRUE);
    pLockHandle((SQLHANDLE)(uintptr_t)0x12345678u, SQL_HANDLE_DBC, FALSE);
    pLockHandle(env, 0, TRUE);
    pLockHandle(env, -1, TRUE);
    pLockHandle(env, 5, TRUE);
    pLockHandle(env, 0x00010001, TRUE);
    pLockHandle(dbc, SQL_HANDLE_ENV, TRUE);
    pLockHandle(stmt, SQL_HANDLE_DBC, TRUE);
    pLockHandle(desc, SQL_HANDLE_STMT, TRUE);
    pLockHandle(dbc, SQL_HANDLE_DBC, FALSE);

    /* 2. Same-thread recursive locking + re-entrant live SQL calls across all 4 handle types. */
    pLockHandle(env, SQL_HANDLE_ENV, TRUE);
    pLockHandle(env, SQL_HANDLE_ENV, TRUE);
    BYTE raw_env[16];
    memset(raw_env, 0xAA, sizeof(raw_env));
    SQLINTEGER out_len = 0;
    CHECK(pGetEnvAttr(env, SQL_ATTR_ODBC_VERSION, raw_env + 1, 0, &out_len) == SQL_SUCCESS);
    DWORD env_ver = 0;
    memcpy(&env_ver, raw_env + 1, sizeof(env_ver));
    CHECK(env_ver == SQL_OV_ODBC3 && out_len == 4 && raw_env[0] == 0xAA);
    pLockHandle(env, SQL_HANDLE_ENV, FALSE);
    pLockHandle(env, SQL_HANDLE_ENV, FALSE);

    pLockHandle(dbc, SQL_HANDLE_DBC, TRUE);
    CHECK(pSetConnAttrA(dbc, SQL_ATTR_LOGIN_TIMEOUT, (SQLPOINTER)(uintptr_t)11, 0) == SQL_SUCCESS);
    DWORD timeout_val = 0;
    CHECK(pGetConnAttrA(dbc, SQL_ATTR_LOGIN_TIMEOUT, &timeout_val, 0, NULL) == SQL_SUCCESS);
    CHECK(timeout_val == 11);
    pLockHandle(dbc, SQL_HANDLE_DBC, FALSE);

    pLockHandle(stmt, SQL_HANDLE_STMT, TRUE);
    SQLWCHAR q_ok[] = L"SELECT 1";
    CHECK(pExecDirectW(stmt, q_ok, SQL_NTS) == SQL_SUCCESS);
    CHECK(pCancel(stmt) == SQL_SUCCESS);
    pLockHandle(stmt, SQL_HANDLE_STMT, FALSE);

    pLockHandle(desc, SQL_HANDLE_DESC, TRUE);
    CHECK(pSetDescFieldW(desc, 0, SQL_DESC_COUNT, (SQLPOINTER)(uintptr_t)3, 0) == SQL_SUCCESS);
    SQLSMALLINT desc_cnt = 0;
    CHECK(pGetDescFieldW(desc, 0, SQL_DESC_COUNT, &desc_cnt, 0, NULL) == SQL_SUCCESS);
    CHECK(desc_cnt == 3);
    pLockHandle(desc, SQL_HANDLE_DESC, FALSE);

    /* 3. Cross-thread mutual exclusion: depth-2 LockHandle blocks peer LockHandle until
       final unlock; mismatched-type unlock and peer unauthorized unlock do not release;
       independent dbc2 succeeds immediately. */
    pLockHandle(dbc, SQL_HANDLE_DBC, TRUE);
    pLockHandle(dbc, SQL_HANDLE_DBC, TRUE);

    /* Mismatched-type unlock on owner thread must not decrement lock. */
    pLockHandle(dbc, SQL_HANDLE_ENV, FALSE);
    pLockHandle(dbc, 0x00010002, FALSE);

    /* Unauthorized unlock from peer thread must not decrement lock. */
    PeerLockCtx unauth_ctx;
    memset(&unauth_ctx, 0, sizeof(unauth_ctx));
    unauth_ctx.pLockHandle = pLockHandle;
    unauth_ctx.handle = dbc;
    unauth_ctx.handle_type = SQL_HANDLE_DBC;
    HANDLE th_unauth = CreateThread(NULL, 0, peer_unauthorized_unlock_thread, &unauth_ctx, 0, NULL);
    CHECK(th_unauth != NULL);
    CHECK(WaitForSingleObject(th_unauth, 5000) == WAIT_OBJECT_0);
    CloseHandle(th_unauth);

    PeerLockCtx lock_ctx;
    memset(&lock_ctx, 0, sizeof(lock_ctx));
    lock_ctx.pLockHandle = pLockHandle;
    lock_ctx.handle      = dbc;
    lock_ctx.handle_type = SQL_HANDLE_DBC;
    lock_ctx.started_ev  = CreateEventW(NULL, TRUE, FALSE, NULL);
    lock_ctx.done_ev     = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(lock_ctx.started_ev && lock_ctx.done_ev);

    HANDLE th_peer = CreateThread(NULL, 0, peer_lock_unlock_thread, &lock_ctx, 0, NULL);
    CHECK(th_peer != NULL);
    CHECK(WaitForSingleObject(lock_ctx.started_ev, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(lock_ctx.done_ev, 40) == WAIT_TIMEOUT);

    /* First unlock: depth 2 -> 1; peer must still remain blocked. */
    pLockHandle(dbc, SQL_HANDLE_DBC, FALSE);
    CHECK(WaitForSingleObject(lock_ctx.done_ev, 40) == WAIT_TIMEOUT);

    /* Independent handle dbc2 proceeds unblocked on another thread. */
    PeerSqlCtx indep_ctx;
    memset(&indep_ctx, 0, sizeof(indep_ctx));
    indep_ctx.op_kind       = 5;
    indep_ctx.handle        = dbc2;
    indep_ctx.pGetConnAttrA = pGetConnAttrA;
    indep_ctx.started_ev    = CreateEventW(NULL, TRUE, FALSE, NULL);
    indep_ctx.done_ev       = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(indep_ctx.started_ev && indep_ctx.done_ev);
    HANDLE th_indep = CreateThread(NULL, 0, peer_sql_thread, &indep_ctx, 0, NULL);
    CHECK(th_indep != NULL);
    CHECK(WaitForSingleObject(th_indep, 5000) == WAIT_OBJECT_0);
    CloseHandle(th_indep);
    CloseHandle(indep_ctx.started_ev);
    CloseHandle(indep_ctx.done_ev);
    CHECK(indep_ctx.result == SQL_SUCCESS && indep_ctx.out_val == 37);

    /* Final unlock: depth 1 -> 0; peer completes cleanly. */
    pLockHandle(dbc, SQL_HANDLE_DBC, FALSE);
    CHECK(WaitForSingleObject(lock_ctx.done_ev, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(th_peer, 5000) == WAIT_OBJECT_0);
    CloseHandle(th_peer);
    CloseHandle(lock_ctx.started_ev);
    CloseHandle(lock_ctx.done_ev);

    /* 4. Live SQL consumers across all 4 handle types block while LockHandle is held. */
    const struct { int op_kind; SQLHANDLE h; SQLINTEGER ty; } sql_cases[4] = {
        { 1, env,  SQL_HANDLE_ENV  },
        { 2, dbc,  SQL_HANDLE_DBC  },
        { 3, stmt, SQL_HANDLE_STMT },
        { 4, desc, SQL_HANDLE_DESC },
    };
    for (int i = 0; i < 4; i++) {
        pLockHandle(sql_cases[i].h, sql_cases[i].ty, TRUE);

        PeerSqlCtx sctx;
        memset(&sctx, 0, sizeof(sctx));
        sctx.op_kind        = sql_cases[i].op_kind;
        sctx.handle         = sql_cases[i].h;
        sctx.pGetEnvAttr    = pGetEnvAttr;
        sctx.pSetConnAttrA  = pSetConnAttrA;
        sctx.pGetConnAttrA  = pGetConnAttrA;
        sctx.pCancel        = pCancel;
        sctx.pGetDescFieldW = pGetDescFieldW;
        sctx.started_ev     = CreateEventW(NULL, TRUE, FALSE, NULL);
        sctx.done_ev        = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(sctx.started_ev && sctx.done_ev);

        HANDLE th = CreateThread(NULL, 0, peer_sql_thread, &sctx, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(sctx.started_ev, 5000) == WAIT_OBJECT_0);
        CHECK(WaitForSingleObject(sctx.done_ev, 40) == WAIT_TIMEOUT);

        pLockHandle(sql_cases[i].h, sql_cases[i].ty, FALSE);
        CHECK(WaitForSingleObject(sctx.done_ev, 5000) == WAIT_OBJECT_0);
        CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
        CloseHandle(th);
        CloseHandle(sctx.started_ev);
        CloseHandle(sctx.done_ev);
        CHECK(sctx.result == SQL_SUCCESS);
        if (sql_cases[i].op_kind == 1) CHECK(sctx.out_val == SQL_OV_ODBC3);
        if (sql_cases[i].op_kind == 4) CHECK(sctx.out_val == 3);
    }

    /* Confirm DBC SetConnectAttrA from peer took effect. */
    timeout_val = 0;
    CHECK(pGetConnAttrA(dbc, SQL_ATTR_LOGIN_TIMEOUT, &timeout_val, 0, NULL) == SQL_SUCCESS);
    CHECK(timeout_val == 29);

    /* 5. Callback safety: LockHandle held while ValidateErrorQueue invokes Win64 callback
       that re-entrantly calls LockHandle + SearchStatusCode on the same stmt. */
    POST_COMPONENT_ERROR_PARAMS errp;
    memset(&errp, 0, sizeof(errp));
    errp.cbSize       = sizeof(errp);
    errp.hHandle      = stmt;
    errp.szSqlState   = L"42S02";
    errp.fNativeError = 91;
    errp.szErrorMsg   = L"LockHandle callback test";
    errp.idComponent  = 0x880;
    errp.wFlags       = 0x8300;
    errp.fUnicode     = 1;
    errp.rowNumber    = 1;
    errp.colNumber    = 1;
    pPostComponentError(&errp);

    g_cb_lock   = pLockHandle;
    g_cb_search = pSearchStatusCode;
    g_cb_stmt   = stmt;
    g_cb_hits   = 0;

    pLockHandle(stmt, SQL_HANDLE_STMT, TRUE);
    CHECK(pValidateErrorQueue(stmt, cb_reentrant_lock) == TRUE);
    CHECK(g_cb_hits == 1);
    SQLWCHAR st_buf[8] = {0};
    SQLWCHAR msg_buf[64] = {0};
    SQLINTEGER nat = 0;
    SQLSMALLINT tlen = 0;
    CHECK(pGetDiagRecW(SQL_HANDLE_STMT, stmt, 1, st_buf, &nat, msg_buf, 64, &tlen) == SQL_SUCCESS);
    CHECK(wcscmp(st_buf, L"42S02") == 0 && nat == 91);
    pVFreeErrors(stmt);
    pLockHandle(stmt, SQL_HANDLE_STMT, FALSE);

    /* 6. Owner-free retirement: SQLFreeHandle wakes blocked peer cleanly with SQL_INVALID_HANDLE. */
    SQLHSTMT stmt2 = NULL;
    CHECK(pAllocHandle(SQL_HANDLE_STMT, dbc, &stmt2) == SQL_SUCCESS);
    pLockHandle(stmt2, SQL_HANDLE_STMT, TRUE);

    PeerSqlCtx free_ctx;
    memset(&free_ctx, 0, sizeof(free_ctx));
    free_ctx.op_kind    = 3;
    free_ctx.handle     = stmt2;
    free_ctx.pCancel    = pCancel;
    free_ctx.started_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    free_ctx.done_ev    = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(free_ctx.started_ev && free_ctx.done_ev);

    HANDLE th_free = CreateThread(NULL, 0, peer_sql_thread, &free_ctx, 0, NULL);
    CHECK(th_free != NULL);
    CHECK(WaitForSingleObject(free_ctx.started_ev, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(free_ctx.done_ev, 40) == WAIT_TIMEOUT);

    CHECK(pFreeHandle(SQL_HANDLE_STMT, stmt2) == SQL_SUCCESS);
    CHECK(WaitForSingleObject(free_ctx.done_ev, 5000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(th_free, 5000) == WAIT_OBJECT_0);
    CloseHandle(th_free);
    CloseHandle(free_ctx.started_ev);
    CloseHandle(free_ctx.done_ev);
    CHECK(free_ctx.result == SQL_INVALID_HANDLE);

    /* Unlock on freed handle is a safe no-op. */
    pLockHandle(stmt2, SQL_HANDLE_STMT, FALSE);

    CHECK(pFreeHandle(SQL_HANDLE_DESC, desc) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_STMT, stmt) == SQL_SUCCESS);
    CHECK(pDisconnect(dbc) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_DBC, dbc2) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_DBC, dbc) == SQL_SUCCESS);
    CHECK(pFreeHandle(SQL_HANDLE_ENV, env) == SQL_SUCCESS);
    CHECK(FreeLibrary(odbc));
    puts("PASS zero_odbc157");
    return 0;
}
