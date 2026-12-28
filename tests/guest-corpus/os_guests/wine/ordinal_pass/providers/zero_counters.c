// Win64 guest test for PDH SQL database/log-set APIs, real USER32 counter/data-source
// browse dialogs, and VB wrappers (18 providers).
#undef _WIN32_WINNT
#include "check.h"
#include <pdh.h>
#include <pdhmsg.h>
#include <stddef.h>

_Static_assert(sizeof(PDH_BROWSE_DLG_CONFIG_A) == 72, "PDH_BROWSE_DLG_CONFIG_A size");
_Static_assert(sizeof(PDH_BROWSE_DLG_CONFIG_W) == 72, "PDH_BROWSE_DLG_CONFIG_W size");
_Static_assert(sizeof(PDH_BROWSE_DLG_CONFIG_HA) == 72, "PDH_BROWSE_DLG_CONFIG_HA size");
_Static_assert(sizeof(PDH_BROWSE_DLG_CONFIG_HW) == 72, "PDH_BROWSE_DLG_CONFIG_HW size");
_Static_assert(offsetof(PDH_BROWSE_DLG_CONFIG_W, hWndOwner) == 8, "hWndOwner offset");
_Static_assert(offsetof(PDH_BROWSE_DLG_CONFIG_W, szDataSource) == 16, "szDataSource offset");
_Static_assert(offsetof(PDH_BROWSE_DLG_CONFIG_W, szReturnPathBuffer) == 24, "szReturnPathBuffer offset");
_Static_assert(offsetof(PDH_BROWSE_DLG_CONFIG_W, cchReturnPathLength) == 32, "cchReturnPathLength offset");
_Static_assert(offsetof(PDH_BROWSE_DLG_CONFIG_W, pCallBack) == 40, "pCallBack offset");
_Static_assert(offsetof(PDH_BROWSE_DLG_CONFIG_W, dwCallBackArg) == 48, "dwCallBackArg offset");
_Static_assert(offsetof(PDH_BROWSE_DLG_CONFIG_W, CallBackStatus) == 56, "CallBackStatus offset");
_Static_assert(offsetof(PDH_BROWSE_DLG_CONFIG_W, dwDefaultDetailLevel) == 60, "dwDefaultDetailLevel offset");
_Static_assert(offsetof(PDH_BROWSE_DLG_CONFIG_W, szDialogBoxCaption) == 64, "szDialogBoxCaption offset");

#define IMPORT(mod, name) __typeof__(&name) p##name = (void *)GetProcAddress(mod, #name); CHECK(p##name)

typedef PDH_STATUS (WINAPI *vb_open_log_fn)(
    LPCSTR, DWORD, LPDWORD, PDH_HQUERY, DWORD, LPCSTR, PDH_HLOG *);
typedef DWORD (WINAPI *vb_create_list_fn)(DWORD, LPCSTR);
typedef DWORD (WINAPI *vb_get_list_fn)(DWORD, LPSTR, DWORD);
typedef DWORD (WINAPI *vb_get_one_fn)(LPSTR, DWORD, DWORD, LPCSTR);

typedef BOOL (WINAPI *sql_write_dsn_w_fn)(LPCWSTR, LPCWSTR);
typedef BOOL (WINAPI *sql_write_prof_w_fn)(LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR);
typedef BOOL (WINAPI *sql_remove_dsn_w_fn)(LPCWSTR);

#define IDC_PDH_OBJECTS 1002
#define IDC_PDH_PATH    1005
#define IDC_PDH_ADD     1006
#define IDC_DS_PATH     1103

static int g_owner_mode = 0;
static LRESULT g_seen_objects = 0;
static wchar_t g_ds_target[MAX_PATH];

static LRESULT CALLBACK owner_wnd_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_ENTERIDLE && wp == MSGF_DIALOGBOX && lp != 0) {
        HWND hdlg = (HWND)lp;
        switch (g_owner_mode) {
            case 1: {
                HWND lb = GetDlgItem(hdlg, IDC_PDH_OBJECTS);
                g_seen_objects = SendMessageW(lb, LB_GETCOUNT, 0, 0);
                PostMessageW(hdlg, WM_COMMAND, IDOK, 0);
                break;
            }
            case 2: {
                // Keep caller's bInitializePath text intact and confirm with IDOK.
                PostMessageW(hdlg, WM_COMMAND, IDOK, 0);
                break;
            }
            case 3: {
                // Multi-counter add + callback retry test.
                SetDlgItemTextW(hdlg, IDC_PDH_PATH, L"\\Memory\\Available MBytes");
                SendMessageW(hdlg, WM_COMMAND, IDC_PDH_ADD, 0);
                SetDlgItemTextW(hdlg, IDC_PDH_PATH, L"\\System\\System Up Time");
                SendMessageW(hdlg, WM_COMMAND, IDC_PDH_ADD, 0);
                PostMessageW(hdlg, WM_COMMAND, IDOK, 0);
                break;
            }
            case 4: {
                // Explicit cancel.
                PostMessageW(hdlg, WM_COMMAND, IDCANCEL, 0);
                break;
            }
            case 5: {
                // PdhSelectDataSource: choose log file path.
                SetDlgItemTextW(hdlg, IDC_DS_PATH, g_ds_target);
                PostMessageW(hdlg, WM_COMMAND, IDOK, 0);
                break;
            }
            case 6: {
                // PdhSelectDataSource: choose real-time (empty path).
                SetDlgItemTextW(hdlg, IDC_DS_PATH, L"");
                PostMessageW(hdlg, WM_COMMAND, IDOK, 0);
                break;
            }
            default:
                break;
        }
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

typedef struct {
    PDH_BROWSE_DLG_CONFIG_HW *cfg;
    wchar_t *big_buf;
    DWORD big_cch;
    int calls;
    int saw_more_data;
} retry_cb_ctx;

static PDH_STATUS WINAPI browse_retry_cb(DWORD_PTR arg) {
    retry_cb_ctx *ctx = (retry_cb_ctx *)arg;
    ctx->calls++;
    if (ctx->cfg->CallBackStatus == (PDH_STATUS)PDH_MORE_DATA) {
        ctx->saw_more_data++;
        ctx->cfg->szReturnPathBuffer = ctx->big_buf;
        ctx->cfg->cchReturnPathLength = ctx->big_cch;
        return (PDH_STATUS)PDH_RETRY;
    }
    return ERROR_SUCCESS;
}

static int g_hook_mode = 0;
static int g_hook_fired = 0;
static HHOOK g_cwp_hook = NULL;

static LRESULT CALLBACK vb_cwp_hook(int code, WPARAM wp, LPARAM lp) {
    if (code == HC_ACTION && lp != 0) {
        const CWPSTRUCT *cwp = (const CWPSTRUCT *)lp;
        if (cwp->message == WM_SHOWWINDOW && cwp->wParam == TRUE && g_hook_mode != 0) {
            wchar_t title[128] = {0};
            GetWindowTextW(cwp->hwnd, title, 128);
            if (wcsstr(title, L"VBMultiCap") != NULL && g_hook_mode == 1) {
                g_hook_fired++;
                SetDlgItemTextW(cwp->hwnd, IDC_PDH_PATH, L"\\Memory\\Available MBytes");
                SendMessageW(cwp->hwnd, WM_COMMAND, IDC_PDH_ADD, 0);
                SetDlgItemTextW(cwp->hwnd, IDC_PDH_PATH, L"\\System\\System Up Time");
                SendMessageW(cwp->hwnd, WM_COMMAND, IDC_PDH_ADD, 0);
                PostMessageW(cwp->hwnd, WM_COMMAND, IDOK, 0);
            } else if (wcsstr(title, L"VBOneCap") != NULL && g_hook_mode == 2) {
                g_hook_fired++;
                SetDlgItemTextW(cwp->hwnd, IDC_PDH_PATH, L"\\System\\System Up Time");
                PostMessageW(cwp->hwnd, WM_COMMAND, IDOK, 0);
            }
        }
    }
    return CallNextHookEx(g_cwp_hook, code, wp, lp);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE pdh = LoadLibraryA("pdh.dll");
    HMODULE odbccp = LoadLibraryA("odbccp32.dll");
    CHECK(pdh && odbccp);

    /* Resolve all 18 new PDH providers + supporting PDH/ODBC functions. */
    IMPORT(pdh, PdhCreateSQLTablesA);
    IMPORT(pdh, PdhCreateSQLTablesW);
    IMPORT(pdh, PdhVerifySQLDBA);
    IMPORT(pdh, PdhVerifySQLDBW);
    IMPORT(pdh, PdhEnumLogSetNamesA);
    IMPORT(pdh, PdhEnumLogSetNamesW);
    IMPORT(pdh, PdhGetLogSetGUID);
    IMPORT(pdh, PdhSetLogSetRunID);
    IMPORT(pdh, PdhBrowseCountersA);
    IMPORT(pdh, PdhBrowseCountersW);
    IMPORT(pdh, PdhBrowseCountersHA);
    IMPORT(pdh, PdhBrowseCountersHW);
    IMPORT(pdh, PdhSelectDataSourceA);
    IMPORT(pdh, PdhSelectDataSourceW);

    vb_open_log_fn pPdhVbOpenLog = (void *)GetProcAddress(pdh, "PdhVbOpenLog");
    vb_create_list_fn pPdhVbCreateCounterPathList =
        (void *)GetProcAddress(pdh, "PdhVbCreateCounterPathList");
    vb_get_list_fn pPdhVbGetCounterPathFromList =
        (void *)GetProcAddress(pdh, "PdhVbGetCounterPathFromList");
    vb_get_one_fn pPdhVbGetOneCounterPath =
        (void *)GetProcAddress(pdh, "PdhVbGetOneCounterPath");
    CHECK(pPdhVbOpenLog && pPdhVbCreateCounterPathList && pPdhVbGetCounterPathFromList
          && pPdhVbGetOneCounterPath);

    IMPORT(pdh, PdhOpenQueryA);
    IMPORT(pdh, PdhOpenQueryH);
    IMPORT(pdh, PdhAddCounterA);
    IMPORT(pdh, PdhCollectQueryData);
    IMPORT(pdh, PdhGetFormattedCounterValue);
    IMPORT(pdh, PdhCloseQuery);
    IMPORT(pdh, PdhOpenLogA);
    IMPORT(pdh, PdhUpdateLogA);
    IMPORT(pdh, PdhGetLogFileSize);
    IMPORT(pdh, PdhCloseLog);
    IMPORT(pdh, PdhBindInputDataSourceA);
    IMPORT(pdh, PdhGetDataSourceTimeRangeH);

    sql_write_dsn_w_fn pSQLWriteDSNToIniW = (void *)GetProcAddress(odbccp, "SQLWriteDSNToIniW");
    sql_write_prof_w_fn pSQLWritePrivateProfileStringW =
        (void *)GetProcAddress(odbccp, "SQLWritePrivateProfileStringW");
    sql_remove_dsn_w_fn pSQLRemoveDSNFromIniW =
        (void *)GetProcAddress(odbccp, "SQLRemoveDSNFromIniW");
    CHECK(pSQLWriteDSNToIniW && pSQLWritePrivateProfileStringW && pSQLRemoveDSNFromIniW);

    /* ---------------------------------------------------------------------
     * 1. SQL / ODBC performance log tables, verify, log sets, GUID, RunID,
     *    and PdhVbOpenLog (CSV + SQL).
     * --------------------------------------------------------------------- */
    char tmp_dir[MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, tmp_dir) > 0);
    char db_path_a[MAX_PATH];
    snprintf(db_path_a, sizeof(db_path_a), "%spdh_zero_sql.db", tmp_dir);
    DeleteFileA(db_path_a);
    wchar_t db_path_w[MAX_PATH];
    CHECK(MultiByteToWideChar(CP_ACP, 0, db_path_a, -1, db_path_w, MAX_PATH) > 0);

    const char *dsn_a = "PdhZeroCountersDsn";
    const wchar_t *dsn_w = L"PdhZeroCountersDsn";
    CHECK(pSQLWriteDSNToIniW(dsn_w, L"SQLite3 ODBC Driver"));
    CHECK(pSQLWritePrivateProfileStringW(dsn_w, L"Database", db_path_w, L"ODBC.INI"));

    // Negative SQL checks: NULL, missing DSN, tables absent before creation.
    CHECK((DWORD)pPdhCreateSQLTablesA(NULL) == PDH_INVALID_ARGUMENT);
    CHECK((DWORD)pPdhCreateSQLTablesW(NULL) == PDH_INVALID_ARGUMENT);
    CHECK((DWORD)pPdhVerifySQLDBA(NULL) == PDH_INVALID_ARGUMENT);
    CHECK((DWORD)pPdhVerifySQLDBW(NULL) == PDH_INVALID_ARGUMENT);
    CHECK((DWORD)pPdhVerifySQLDBW(L"NoSuchPdhDsn_Zero") == PDH_SQL_CONNECT_FAILED);
    CHECK((DWORD)pPdhCreateSQLTablesA("NoSuchPdhDsn_Zero") == PDH_SQL_CONNECT_FAILED);
    CHECK((DWORD)pPdhVerifySQLDBA(dsn_a) == PDH_INVALID_SQLDB);
    DWORD enum_len = 0;
    CHECK((DWORD)pPdhEnumLogSetNamesA(NULL, NULL, &enum_len) == PDH_INVALID_ARGUMENT);
    CHECK((DWORD)pPdhEnumLogSetNamesW(dsn_w, NULL, &enum_len) == PDH_INVALID_SQLDB);

    // Create tables via A and verify via both W and A (with SQL: prefix).
    CHECK(pPdhCreateSQLTablesA(dsn_a) == ERROR_SUCCESS);
    CHECK(pPdhCreateSQLTablesW(dsn_w) == ERROR_SUCCESS);
    CHECK(pPdhVerifySQLDBW(dsn_w) == ERROR_SUCCESS);
    CHECK(pPdhVerifySQLDBA("SQL:PdhZeroCountersDsn") == ERROR_SUCCESS);

    // Log 2 real samples via PdhVbOpenLog(PDH_LOG_TYPE_SQL).
    PDH_HQUERY q = NULL;
    PDH_HCOUNTER c_mem = NULL;
    CHECK(pPdhOpenQueryA(NULL, 0, &q) == ERROR_SUCCESS && q != NULL);
    CHECK(pPdhAddCounterA(q, "\\Memory\\Available MBytes", 0, &c_mem) == ERROR_SUCCESS);

    DWORD sql_type = PDH_LOG_TYPE_SQL;
    PDH_HLOG sql_log = NULL;
    CHECK((DWORD)pPdhVbOpenLog(NULL, PDH_LOG_WRITE_ACCESS, &sql_type, q, 0, NULL, &sql_log)
          == PDH_INVALID_ARGUMENT);
    CHECK(pPdhVbOpenLog("SQL:PdhZeroCountersDsn!ZeroSet1",
                        PDH_LOG_WRITE_ACCESS | PDH_LOG_CREATE_ALWAYS,
                        &sql_type, q, 0, NULL, &sql_log) == ERROR_SUCCESS);
    CHECK(sql_type == PDH_LOG_TYPE_SQL && sql_log != NULL);

    // PdhSetLogSetRunID & PdhGetLogSetGUID (positive + negative + unaligned out).
    CHECK((DWORD)pPdhSetLogSetRunID(NULL, 7) == PDH_INVALID_HANDLE);
    CHECK((DWORD)pPdhGetLogSetGUID(NULL, NULL, NULL) == PDH_INVALID_HANDLE);
    CHECK((DWORD)pPdhGetLogSetGUID(sql_log, NULL, NULL) == PDH_INVALID_ARGUMENT);
    CHECK(pPdhSetLogSetRunID(sql_log, 1234) == ERROR_SUCCESS);

    unsigned char guid_slab[sizeof(GUID) + 2];
    unsigned char run_slab[sizeof(int) + 2];
    memset(guid_slab, 0xAA, sizeof(guid_slab));
    memset(run_slab, 0xBB, sizeof(run_slab));
    CHECK(pPdhGetLogSetGUID(sql_log, (GUID *)(guid_slab + 1), (int *)(run_slab + 1)) == ERROR_SUCCESS);
    CHECK(guid_slab[0] == 0xAA && guid_slab[sizeof(guid_slab) - 1] == 0xAA);
    CHECK(run_slab[0] == 0xBB && run_slab[sizeof(run_slab) - 1] == 0xBB);
    GUID saved_guid;
    int saved_run = 0;
    memcpy(&saved_guid, guid_slab + 1, sizeof(saved_guid));
    memcpy(&saved_run, run_slab + 1, sizeof(saved_run));
    CHECK(saved_run == 1234);
    unsigned char zero_guid[16] = {0};
    CHECK(memcmp(&saved_guid, zero_guid, 16) != 0);

    CHECK(pPdhUpdateLogA(sql_log, NULL) == ERROR_SUCCESS);
    Sleep(10);
    CHECK(pPdhUpdateLogA(sql_log, NULL) == ERROR_SUCCESS);
    LONGLONG sql_recs = 0;
    CHECK(pPdhGetLogFileSize(sql_log, &sql_recs) == ERROR_SUCCESS && sql_recs == 2);
    CHECK(pPdhCloseLog(sql_log, PDH_FLAGS_CLOSE_QUERY) == ERROR_SUCCESS);

    // PdhEnumLogSetNamesA/W (PDH_MORE_DATA + unaligned readback).
    enum_len = 0;
    CHECK((DWORD)pPdhEnumLogSetNamesA("SQL:PdhZeroCountersDsn", NULL, &enum_len) == PDH_MORE_DATA);
    CHECK(enum_len == (DWORD)(strlen("ZeroSet1") + 2));
    unsigned char set_a_slab[66];
    memset(set_a_slab, 0xCC, sizeof(set_a_slab));
    CHECK(pPdhEnumLogSetNamesA("SQL:PdhZeroCountersDsn", (LPSTR)(set_a_slab + 1), &enum_len) == ERROR_SUCCESS);
    CHECK(!strcmp((const char *)(set_a_slab + 1), "ZeroSet1"));
    CHECK(set_a_slab[0] == 0xCC && set_a_slab[1 + enum_len] == 0xCC);

    DWORD wlen = 0;
    CHECK((DWORD)pPdhEnumLogSetNamesW(dsn_w, NULL, &wlen) == PDH_MORE_DATA);
    CHECK(wlen == (DWORD)(wcslen(L"ZeroSet1") + 2));
    wchar_t set_w[64] = {0};
    CHECK(pPdhEnumLogSetNamesW(dsn_w, set_w, &wlen) == ERROR_SUCCESS);
    CHECK(!wcscmp(set_w, L"ZeroSet1"));

    // Reopen SQL log read-only and verify GUID, RunID, ACCESS_DENIED on SetRunID, and playback.
    DWORD rsql_type = PDH_LOG_TYPE_UNDEFINED;
    PDH_HLOG rsql = NULL;
    CHECK(pPdhOpenLogA("SQL:PdhZeroCountersDsn!ZeroSet1",
                       PDH_LOG_READ_ACCESS | PDH_LOG_OPEN_EXISTING,
                       &rsql_type, NULL, 0, NULL, &rsql) == ERROR_SUCCESS);
    CHECK(rsql_type == PDH_LOG_TYPE_SQL);
    GUID read_guid;
    int read_run = 0;
    CHECK(pPdhGetLogSetGUID(rsql, &read_guid, &read_run) == ERROR_SUCCESS);
    CHECK(memcmp(&read_guid, &saved_guid, sizeof(GUID)) == 0 && read_run == 1234);
    CHECK((DWORD)pPdhSetLogSetRunID(rsql, 999) == PDH_ACCESS_DENIED);

    PDH_HQUERY rq = NULL;
    PDH_HCOUNTER rc = NULL;
    CHECK(pPdhOpenQueryH(rsql, 0, &rq) == ERROR_SUCCESS);
    CHECK(pPdhAddCounterA(rq, "\\Memory\\Available MBytes", 0, &rc) == ERROR_SUCCESS);
    CHECK(pPdhCollectQueryData(rq) == ERROR_SUCCESS);
    PDH_FMT_COUNTERVALUE fv;
    memset(&fv, 0, sizeof(fv));
    CHECK(pPdhGetFormattedCounterValue(rc, PDH_FMT_DOUBLE, NULL, &fv) == ERROR_SUCCESS);
    CHECK(fv.CStatus == PDH_CSTATUS_VALID_DATA && fv.doubleValue > 0.0);
    CHECK(pPdhCloseQuery(rq) == ERROR_SUCCESS);
    CHECK(pPdhCloseLog(rsql, 0) == ERROR_SUCCESS);

    // Prepare a real CSV log via PdhVbOpenLog for non-SQL negative checks + HA/HW/SelectDataSource tests.
    char csv_path[MAX_PATH];
    snprintf(csv_path, sizeof(csv_path), "%spdh_zero_browse.csv", tmp_dir);
    CHECK(MultiByteToWideChar(CP_ACP, 0, csv_path, -1, g_ds_target, MAX_PATH) > 0);
    PDH_HQUERY cq = NULL;
    PDH_HCOUNTER cc = NULL;
    CHECK(pPdhOpenQueryA(NULL, 0, &cq) == ERROR_SUCCESS);
    CHECK(pPdhAddCounterA(cq, "\\Memory\\Available MBytes", 0, &cc) == ERROR_SUCCESS);
    DWORD csv_type = PDH_LOG_TYPE_CSV;
    PDH_HLOG csv_wlog = NULL;
    CHECK(pPdhVbOpenLog(csv_path, PDH_LOG_WRITE_ACCESS | PDH_LOG_CREATE_ALWAYS,
                        &csv_type, cq, 0, NULL, &csv_wlog) == ERROR_SUCCESS);
    // Non-SQL handle must reject SQL-only GUID/RunID APIs honestly.
    CHECK((DWORD)pPdhGetLogSetGUID(csv_wlog, &read_guid, &read_run) == PDH_INVALID_ARGUMENT);
    CHECK((DWORD)pPdhSetLogSetRunID(csv_wlog, 1) == PDH_INVALID_ARGUMENT);
    CHECK(pPdhUpdateLogA(csv_wlog, NULL) == ERROR_SUCCESS);
    CHECK(pPdhCloseLog(csv_wlog, PDH_FLAGS_CLOSE_QUERY) == ERROR_SUCCESS);

    // Bind CSV log as an input data source handle for PdhBrowseCountersHA/HW.
    char csv_msz[MAX_PATH + 2];
    memset(csv_msz, 0, sizeof(csv_msz));
    strcpy(csv_msz, csv_path);
    PDH_HLOG bound_csv = NULL;
    CHECK(pPdhBindInputDataSourceA(&bound_csv, csv_msz) == ERROR_SUCCESS && bound_csv != NULL);

    /* ---------------------------------------------------------------------
     * 2. Guest USER32 dialogs: PdhBrowseCounters{A,W,HA,HW} and
     *    PdhSelectDataSource{A,W}.
     * --------------------------------------------------------------------- */
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = owner_wnd_proc;
    wc.lpszClassName = L"PdhZeroOwnerClass";
    CHECK(RegisterClassExW(&wc) != 0);
    HWND owner = CreateWindowExW(0, L"PdhZeroOwnerClass", L"Owner", 0,
                                 0, 0, 100, 100, NULL, NULL, NULL, NULL);
    CHECK(owner != NULL);

    // Negative validation + un-driven headless cancels honestly.
    CHECK((DWORD)pPdhBrowseCountersA(NULL) == PDH_INVALID_ARGUMENT);
    CHECK((DWORD)pPdhBrowseCountersW(NULL) == PDH_INVALID_ARGUMENT);
    CHECK((DWORD)pPdhBrowseCountersHA(NULL) == PDH_INVALID_ARGUMENT);
    CHECK((DWORD)pPdhBrowseCountersHW(NULL) == PDH_INVALID_ARGUMENT);

    char out_a[256];
    memset(out_a, 0xAA, sizeof(out_a));
    PDH_BROWSE_DLG_CONFIG_A cfga;
    memset(&cfga, 0, sizeof(cfga));
    cfga.bSingleCounterPerDialog = 1;
    cfga.szReturnPathBuffer = out_a;
    cfga.cchReturnPathLength = sizeof(out_a);
    CHECK((DWORD)pPdhBrowseCountersA(&cfga) == PDH_DIALOG_CANCELLED);
    CHECK((unsigned char)out_a[0] == 0xAA);
    cfga.dwDefaultDetailLevel = 999;
    CHECK((DWORD)pPdhBrowseCountersA(&cfga) == PDH_INVALID_ARGUMENT);
    cfga.dwDefaultDetailLevel = PERF_DETAIL_WIZARD;

    // PdhBrowseCountersA with owner + bInitializePath.
    g_owner_mode = 2;
    strcpy(out_a, "\\System\\System Up Time");
    cfga.hWndOwner = owner;
    cfga.bInitializePath = 1;
    cfga.szDialogBoxCaption = "Zero Browse A";
    CHECK(pPdhBrowseCountersA(&cfga) == ERROR_SUCCESS);
    CHECK(!strcmp(out_a, "\\System\\System Up Time"));

    // PdhBrowseCountersW with unaligned struct + live ListBox inspection.
    g_owner_mode = 1;
    g_seen_objects = 0;
    wchar_t out_w[256] = {0};
    unsigned char cfgw_slab[sizeof(PDH_BROWSE_DLG_CONFIG_W) + 2];
    memset(cfgw_slab, 0xDD, sizeof(cfgw_slab));
    PDH_BROWSE_DLG_CONFIG_W cfgw_tmp;
    memset(&cfgw_tmp, 0, sizeof(cfgw_tmp));
    cfgw_tmp.bSingleCounterPerDialog = 1;
    cfgw_tmp.hWndOwner = owner;
    cfgw_tmp.szReturnPathBuffer = out_w;
    cfgw_tmp.cchReturnPathLength = 256;
    cfgw_tmp.dwDefaultDetailLevel = PERF_DETAIL_WIZARD;
    cfgw_tmp.szDialogBoxCaption = L"Zero Browse W";
    memcpy(cfgw_slab + 1, &cfgw_tmp, sizeof(cfgw_tmp));
    CHECK(pPdhBrowseCountersW((PPDH_BROWSE_DLG_CONFIG_W)(cfgw_slab + 1)) == ERROR_SUCCESS);
    CHECK(cfgw_slab[0] == 0xDD && cfgw_slab[sizeof(cfgw_slab) - 1] == 0xDD);
    CHECK(g_seen_objects >= 5 && out_w[0] == L'\\');

    // Explicit cancel returns PDH_DIALOG_CANCELLED.
    g_owner_mode = 4;
    CHECK((DWORD)pPdhBrowseCountersW((PPDH_BROWSE_DLG_CONFIG_W)(cfgw_slab + 1)) == PDH_DIALOG_CANCELLED);

    // PdhBrowseCountersHA against bound CSV log handle (and invalid handle negative check).
    PDH_BROWSE_DLG_CONFIG_HA cfgha;
    memset(&cfgha, 0, sizeof(cfgha));
    cfgha.bSingleCounterPerDialog = 1;
    cfgha.hWndOwner = owner;
    cfgha.hDataSource = (PDH_HLOG)(uintptr_t)0xDEADBEEF;
    cfgha.szReturnPathBuffer = out_a;
    cfgha.cchReturnPathLength = sizeof(out_a);
    CHECK((DWORD)pPdhBrowseCountersHA(&cfgha) == PDH_INVALID_HANDLE);

    g_owner_mode = 1;
    g_seen_objects = 0;
    memset(out_a, 0, sizeof(out_a));
    cfgha.hDataSource = bound_csv;
    CHECK(pPdhBrowseCountersHA(&cfgha) == ERROR_SUCCESS);
    CHECK(g_seen_objects == 1 && strstr(out_a, "Available MBytes") != NULL);

    // PdhBrowseCountersHW with CounterPathCallBack + PDH_MORE_DATA -> PDH_RETRY resize.
    g_owner_mode = 3;
    wchar_t tiny_w[4] = {0};
    wchar_t big_w[256] = {0};
    PDH_BROWSE_DLG_CONFIG_HW cfghw;
    memset(&cfghw, 0, sizeof(cfghw));
    retry_cb_ctx rctx = { &cfghw, big_w, 256, 0, 0 };
    cfghw.hWndOwner = owner;
    cfghw.hDataSource = NULL;
    cfghw.szReturnPathBuffer = tiny_w;
    cfghw.cchReturnPathLength = 4;
    cfghw.pCallBack = browse_retry_cb;
    cfghw.dwCallBackArg = (DWORD_PTR)&rctx;
    cfghw.dwDefaultDetailLevel = PERF_DETAIL_WIZARD;
    CHECK(pPdhBrowseCountersHW(&cfghw) == ERROR_SUCCESS);
    CHECK(rctx.saw_more_data >= 1 && rctx.calls >= 3);
    CHECK(!wcscmp(big_w, L"\\System\\System Up Time"));

    // PdhSelectDataSourceA & PdhSelectDataSourceW (positive + negative + buffer sizing).
    DWORD ds_len = 0;
    CHECK((DWORD)pPdhSelectDataSourceA(owner, 0x80, out_a, &ds_len) == PDH_INVALID_ARGUMENT);
    CHECK((DWORD)pPdhSelectDataSourceW(owner, 0, NULL, NULL) == PDH_INVALID_ARGUMENT);
    g_owner_mode = 4;
    ds_len = 64;
    CHECK((DWORD)pPdhSelectDataSourceA(owner, 0, out_a, &ds_len) == PDH_DIALOG_CANCELLED);

    g_owner_mode = 6;
    ds_len = sizeof(out_a);
    out_a[0] = 'X';
    CHECK(pPdhSelectDataSourceA(owner, 0, out_a, &ds_len) == ERROR_SUCCESS);
    CHECK(out_a[0] == '\0' && ds_len == 1);

    g_owner_mode = 5;
    ds_len = 4;
    CHECK((DWORD)pPdhSelectDataSourceW(owner, PDH_FLAGS_FILE_BROWSER_ONLY, out_w, &ds_len)
          == PDH_MORE_DATA);
    CHECK(ds_len == (DWORD)(wcslen(g_ds_target) + 1));
    CHECK(pPdhSelectDataSourceW(owner, PDH_FLAGS_FILE_BROWSER_ONLY, out_w, &ds_len) == ERROR_SUCCESS);
    CHECK(!wcscmp(out_w, g_ds_target));

    /* ---------------------------------------------------------------------
     * 3. VB browse wrappers via real WH_CALLWNDPROC hook on guest dialog:
     *    PdhVbCreateCounterPathList, PdhVbGetCounterPathFromList,
     *    PdhVbGetOneCounterPath.
     * --------------------------------------------------------------------- */
    CHECK(pPdhVbCreateCounterPathList(999, "bad") == 0);
    CHECK(pPdhVbCreateCounterPathList(PERF_DETAIL_WIZARD, "UnDriven") == 0);
    CHECK(pPdhVbGetCounterPathFromList(1, out_a, sizeof(out_a)) == 0);
    CHECK(pPdhVbGetOneCounterPath(NULL, 64, PERF_DETAIL_WIZARD, "Bad") == 0);
    CHECK(pPdhVbGetOneCounterPath(out_a, 0, PERF_DETAIL_WIZARD, "Bad") == 0);

    g_cwp_hook = SetWindowsHookExW(WH_CALLWNDPROC, vb_cwp_hook, NULL, GetCurrentThreadId());
    CHECK(g_cwp_hook != NULL);

    g_hook_mode = 1;
    g_hook_fired = 0;
    DWORD vb_count = pPdhVbCreateCounterPathList(PERF_DETAIL_WIZARD, "VBMultiCap");
    CHECK(g_hook_fired == 1 && vb_count == 2);

    unsigned char vb_slab[128];
    memset(vb_slab, 0xEE, sizeof(vb_slab));
    CHECK(pPdhVbGetCounterPathFromList(0, (LPSTR)(vb_slab + 1), 64) == 0);
    CHECK(pPdhVbGetCounterPathFromList(3, (LPSTR)(vb_slab + 1), 64) == 0);
    DWORD n1 = pPdhVbGetCounterPathFromList(1, (LPSTR)(vb_slab + 1), 64);
    CHECK(n1 == (DWORD)strlen("\\Memory\\Available MBytes"));
    CHECK(!strcmp((const char *)(vb_slab + 1), "\\Memory\\Available MBytes"));
    CHECK(vb_slab[0] == 0xEE);
    DWORD n2 = pPdhVbGetCounterPathFromList(2, (LPSTR)(vb_slab + 1), 64);
    CHECK(n2 == (DWORD)strlen("\\System\\System Up Time"));
    CHECK(!strcmp((const char *)(vb_slab + 1), "\\System\\System Up Time"));

    g_hook_mode = 2;
    g_hook_fired = 0;
    memset(vb_slab, 0xEE, sizeof(vb_slab));
    DWORD one_n = pPdhVbGetOneCounterPath((LPSTR)(vb_slab + 1), 64, PERF_DETAIL_WIZARD, "VBOneCap");
    CHECK(g_hook_fired == 1 && one_n == (DWORD)strlen("\\System\\System Up Time"));
    CHECK(!strcmp((const char *)(vb_slab + 1), "\\System\\System Up Time"));
    CHECK(vb_slab[0] == 0xEE);

    g_hook_mode = 0;
    CHECK(UnhookWindowsHookEx(g_cwp_hook));

    /* Cleanup */
    CHECK(pPdhCloseLog(bound_csv, 0) == ERROR_SUCCESS);
    CHECK(DestroyWindow(owner));
    DeleteFileA(csv_path);
    pSQLRemoveDSNFromIniW(dsn_w);
    DeleteFileA(db_path_a);

    puts("PASS zero_counters");
    return 0;
}
