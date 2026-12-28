// Win64 guest coverage for ODBC32 extensible performance counter exports
// (OpenODBCPerfData, #79 CloseODBCPerfData, #80 CollectODBCPerfData) backed by
// configured HKLM\SYSTEM\CurrentControlSet\Services\ODBC\Performance title
// indices and live ODBC Driver Manager connection transitions.
#undef _WIN32_WINNT
#include "check.h"
#include <sql.h>
#include <sqlext.h>
#include <winperf.h>

typedef DWORD (WINAPI *open_perf_fn)(LPWSTR);
typedef DWORD (WINAPI *collect_perf_fn)(LPWSTR, LPVOID *, LPDWORD, LPDWORD);
typedef DWORD (WINAPI *close_perf_fn)(void);

#define ODBC_API(fn) __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(odbc, #fn); CHECK(p##fn)
#define ADV_API(fn) __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(adv, #fn); CHECK(p##fn)

static const WCHAR kPerfSubkey[] = L"SYSTEM\\CurrentControlSet\\Services\\ODBC\\Performance";

static int read_counters(
    collect_perf_fn collect,
    LPWSTR query,
    DWORD expected_first_counter,
    DWORD expected_first_help,
    PERF_OBJECT_TYPE *out_obj,
    DWORD vals[6]
) {
    BYTE raw[1024];
    memset(raw, 0xA5, sizeof(raw));
    LPVOID cur = raw + 1;
    DWORD cb = 960;
    DWORD num_objs = 0;
    CHECK(collect(query, &cur, &cb, &num_objs) == ERROR_SUCCESS);
    CHECK(num_objs == 1 && cb >= 336 && (cb % 8) == 0);
    CHECK((BYTE *)cur == raw + 1 + cb);
    CHECK(raw[0] == 0xA5 && raw[1 + cb] == 0xA5);

    PERF_OBJECT_TYPE obj;
    memcpy(&obj, raw + 1, sizeof(obj));
    CHECK(obj.TotalByteLength == cb);
    CHECK(obj.HeaderLength == sizeof(PERF_OBJECT_TYPE));
    CHECK(obj.DefinitionLength == sizeof(PERF_OBJECT_TYPE) + 6 * sizeof(PERF_COUNTER_DEFINITION));
    CHECK(obj.ObjectNameTitleIndex == expected_first_counter);
    CHECK(obj.ObjectHelpTitleIndex == expected_first_help);
    CHECK(obj.NumCounters == 6);
    CHECK(obj.NumInstances == 1);
    CHECK(obj.CodePage == 0);

    for (DWORD i = 0; i < 6; ++i) {
        PERF_COUNTER_DEFINITION def;
        memcpy(&def, raw + 1 + sizeof(PERF_OBJECT_TYPE) + i * sizeof(PERF_COUNTER_DEFINITION), sizeof(def));
        CHECK(def.ByteLength == sizeof(PERF_COUNTER_DEFINITION));
        CHECK(def.CounterNameTitleIndex == expected_first_counter + (i + 1) * 2);
        CHECK(def.CounterHelpTitleIndex == expected_first_help + (i + 1) * 2);
        DWORD expected_type = (i < 4) ? PERF_COUNTER_COUNTER : PERF_COUNTER_RAWCOUNT;
        CHECK(def.CounterType == expected_type);
        CHECK(def.CounterSize == sizeof(DWORD));
        CHECK(def.CounterOffset == 4 + i * 4);
    }

    const BYTE *inst_ptr = raw + 1 + obj.DefinitionLength;
    PERF_INSTANCE_DEFINITION inst;
    memcpy(&inst, inst_ptr, sizeof(inst));
    CHECK(inst.NameOffset == sizeof(PERF_INSTANCE_DEFINITION));
    CHECK(inst.UniqueID == PERF_NO_UNIQUE_ID);
    CHECK((inst.ByteLength % 8) == 0);
    CHECK(inst.NameLength >= 4 && (inst.NameLength % 2) == 0);
    CHECK(inst.NameOffset + inst.NameLength <= inst.ByteLength);
    // Verify NUL-terminated UTF-16LE instance name and zeroed alignment padding bytes.
    WCHAR first_ch = 0, last_ch = 0xFFFF;
    memcpy(&first_ch, inst_ptr + inst.NameOffset, sizeof(WCHAR));
    memcpy(&last_ch, inst_ptr + inst.NameOffset + inst.NameLength - sizeof(WCHAR), sizeof(WCHAR));
    CHECK(first_ch != 0 && last_ch == 0);
    for (DWORD p = inst.NameOffset + inst.NameLength; p < inst.ByteLength; ++p) {
        CHECK(inst_ptr[p] == 0);
    }

    const BYTE *block = inst_ptr + inst.ByteLength;
    DWORD block_len = 0;
    memcpy(&block_len, block, sizeof(block_len));
    CHECK(block_len == 32);
    CHECK(obj.DefinitionLength + inst.ByteLength + block_len == cb);
    for (int i = 0; i < 6; ++i) {
        memcpy(&vals[i], block + 4 + i * 4, sizeof(DWORD));
    }
    if (out_obj) *out_obj = obj;
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    _Static_assert(sizeof(PERF_OBJECT_TYPE) == 64, "Win64 PERF_OBJECT_TYPE");
    _Static_assert(sizeof(PERF_COUNTER_DEFINITION) == 40, "Win64 PERF_COUNTER_DEFINITION");
    _Static_assert(sizeof(PERF_INSTANCE_DEFINITION) == 24, "Win64 PERF_INSTANCE_DEFINITION");

    HMODULE odbc = LoadLibraryA("odbc32.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(odbc && is_port_builtin(odbc) && adv && is_port_builtin(adv));

    open_perf_fn pOpen = (open_perf_fn)(void *)GetProcAddress(odbc, "OpenODBCPerfData");
    close_perf_fn pClose = (close_perf_fn)(void *)GetProcAddress(odbc, "CloseODBCPerfData");
    collect_perf_fn pCollect = (collect_perf_fn)(void *)GetProcAddress(odbc, "CollectODBCPerfData");
    CHECK(pOpen && pClose && pCollect);
    CHECK((FARPROC)(void *)pClose == GetProcAddress(odbc, MAKEINTRESOURCEA(79)));
    CHECK((FARPROC)(void *)pCollect == GetProcAddress(odbc, MAKEINTRESOURCEA(80)));

    ODBC_API(SQLAllocHandle);
    ODBC_API(SQLSetEnvAttr);
    ODBC_API(SQLDriverConnect);
    ODBC_API(SQLDisconnect);
    ODBC_API(SQLFreeHandle);

    ADV_API(RegCreateKeyExW);
    ADV_API(RegSetValueExW);
    ADV_API(RegDeleteValueW);
    ADV_API(RegDeleteKeyW);
    ADV_API(RegCloseKey);

    // Null output pointers must fail cleanly.
    CHECK(pCollect(NULL, NULL, NULL, NULL) == ERROR_INVALID_PARAMETER);

    // Unconfigured PerfMon indices must fail Open rather than fabricating index 2000.
    pRegDeleteKeyW(HKEY_LOCAL_MACHINE, kPerfSubkey);
    CHECK(pOpen(NULL) == ERROR_FILE_NOT_FOUND);

    // Closed/unopened provider returns ERROR_SUCCESS with 0 bytes and 0 objects.
    BYTE buf[1024];
    LPVOID cur = buf + 1;
    DWORD cb = 960, objs = 99;
    CHECK(pCollect(NULL, &cur, &cb, &objs) == ERROR_SUCCESS && cb == 0 && objs == 0);

    // Invalid registry config (wrong type, zero index, or undersized Last Counter) must fail.
    HKEY hkey = NULL;
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, kPerfSubkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hkey, NULL) == ERROR_SUCCESS);
    WCHAR bad_str[] = L"4200";
    CHECK(pRegSetValueExW(hkey, L"First Counter", 0, REG_SZ, (const BYTE *)bad_str, sizeof(bad_str)) == ERROR_SUCCESS);
    CHECK(pOpen(NULL) == ERROR_INVALID_DATA);

    DWORD zero = 0, first_c = 4200, first_h = 4201, bad_last = 4210, last_c = 4212, last_h = 4213;
    CHECK(pRegSetValueExW(hkey, L"First Counter", 0, REG_DWORD, (const BYTE *)&zero, sizeof(DWORD)) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(hkey, L"First Help", 0, REG_DWORD, (const BYTE *)&first_h, sizeof(DWORD)) == ERROR_SUCCESS);
    CHECK(pOpen(NULL) == ERROR_INVALID_DATA);

    CHECK(pRegSetValueExW(hkey, L"First Counter", 0, REG_DWORD, (const BYTE *)&first_c, sizeof(DWORD)) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(hkey, L"Last Counter", 0, REG_DWORD, (const BYTE *)&bad_last, sizeof(DWORD)) == ERROR_SUCCESS);
    CHECK(pOpen(NULL) == ERROR_INVALID_DATA);

    CHECK(pRegSetValueExW(hkey, L"Last Counter", 0, REG_DWORD, (const BYTE *)&last_c, sizeof(DWORD)) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(hkey, L"Last Help", 0, REG_DWORD, (const BYTE *)&last_h, sizeof(DWORD)) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(hkey) == ERROR_SUCCESS);

    CHECK(pOpen(NULL) == ERROR_SUCCESS);

    // Too-small buffer returns ERROR_MORE_DATA and zeros counts.
    cb = 64;
    objs = 77;
    CHECK(pCollect(NULL, &cur, &cb, &objs) == ERROR_MORE_DATA && cb == 0 && objs == 0);

    // Non-matching query types (including legacy fabricated 2000) return 0 objects.
    WCHAR q_foreign[] = L"Foreign \\\\REMOTE";
    WCHAR q_costly[] = L"Costly";
    WCHAR q_legacy[] = L"2000";
    WCHAR q_other[] = L"99999";
    WCHAR q_global[] = L"Global";
    WCHAR q_idx[] = L"100 4200 500";
    LPWSTR skipped[] = { q_foreign, q_costly, q_legacy, q_other };
    for (int i = 0; i < 4; ++i) {
        cb = 960;
        objs = 55;
        CHECK(pCollect(skipped[i], &cur, &cb, &objs) == ERROR_SUCCESS && cb == 0 && objs == 0);
    }

    PERF_OBJECT_TYPE obj;
    DWORD base[6], after_alloc[6], after_conn[6], after_disc[6];
    if (read_counters(pCollect, q_global, first_c, first_h, &obj, base)) return 1;
    CHECK(base[1] == 0 && base[3] == 0 && base[5] == 0);

    // Unconnected HDBC allocation must NOT inflate Connections Currently Free.
    SQLHANDLE env = NULL, dbc = NULL;
    CHECK(pSQLAllocHandle(SQL_HANDLE_ENV, NULL, &env) == SQL_SUCCESS);
    CHECK(pSQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, (SQLPOINTER)SQL_OV_ODBC3, 0) == SQL_SUCCESS);
    CHECK(pSQLAllocHandle(SQL_HANDLE_DBC, env, &dbc) == SQL_SUCCESS);
    if (read_counters(pCollect, q_idx, first_c, first_h, NULL, after_alloc)) return 1;
    CHECK(after_alloc[4] == base[4] && after_alloc[5] == 0);

    SQLCHAR conn[] = "Driver={SQLite3 ODBC Driver};Database=:memory:";
    CHECK(pSQLDriverConnect(dbc, NULL, conn, SQL_NTS, NULL, 0, NULL, SQL_DRIVER_NOPROMPT) == SQL_SUCCESS);
    if (read_counters(pCollect, NULL, first_c, first_h, NULL, after_conn)) return 1;
    CHECK(after_conn[0] == base[0] + 1 && after_conn[1] == 0 && after_conn[4] == base[4] + 1 && after_conn[5] == 0);

    CHECK(pSQLDisconnect(dbc) == SQL_SUCCESS);
    if (read_counters(pCollect, NULL, first_c, first_h, NULL, after_disc)) return 1;
    CHECK(after_disc[2] == base[2] + 1 && after_disc[3] == 0 && after_disc[4] == base[4] && after_disc[5] == 0);

    CHECK(pSQLFreeHandle(SQL_HANDLE_DBC, dbc) == SQL_SUCCESS);
    CHECK(pSQLFreeHandle(SQL_HANDLE_ENV, env) == SQL_SUCCESS);

    CHECK(pClose() == ERROR_SUCCESS);
    cb = 960;
    objs = 11;
    CHECK(pCollect(q_global, &cur, &cb, &objs) == ERROR_SUCCESS && cb == 0 && objs == 0);

    // Cleanup configured key and verify Open fails again.
    CHECK(pRegDeleteKeyW(HKEY_LOCAL_MACHINE, kPerfSubkey) == ERROR_SUCCESS);
    CHECK(pOpen(NULL) == ERROR_FILE_NOT_FOUND);

    puts("PASS data");
    return 0;
}
