// Independent dynamic Win64 guest test for the local PLA counter-log collection
// engine: PdhPlaStartW, PdhPlaStartA, PdhPlaStopW, PdhPlaStopA
// (verified against Windows Server 2003 SP2 x64 pdh.dll 5.2.3790.4471,
// MSDL 49B0C91891000).
// Strictly guest-local: creates its own temp directory, reads back real CSV/TSV
// files via both Win32 file I/O and PDH log APIs, tests 0x4000 guard-page
// string bounds and unaligned pointers, and deletes all temporary files and
// registry keys before exiting.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)

#ifndef ERROR_SUCCESS
#define ERROR_SUCCESS 0u
#endif

#define PDH_MORE_DATA_VAL                   ((int32_t)0x800007D2u)
#define PDH_CSTATUS_NO_MACHINE_VAL          ((int32_t)0x800007D0u)
#define PDH_CSTATUS_NO_OBJECT_VAL           ((int32_t)0xC0000BB8u)
#define PDH_INVALID_ARGUMENT_VAL            ((int32_t)0xC0000BBDu)
#define PDH_INSUFFICIENT_BUFFER_VAL         ((int32_t)0xC0000BC2u)
#define PDH_FILE_ALREADY_EXISTS_VAL         ((int32_t)0xC0000BD2u)
#define PDH_NOT_IMPLEMENTED_VAL             ((int32_t)0xC0000BD3u)
#define PDH_ACCESS_DENIED_VAL               ((int32_t)0xC0000BDBu)
#define PDH_LOG_FILE_TOO_SMALL_VAL          ((int32_t)0xC0000BDCu)
#define PDH_PLA_ALREADY_RUNNING_VAL         ((int32_t)0xC0000BE9u)
#define PDH_PLA_NOT_FOUND_VAL               ((int32_t)0xC0000BEBu)
#define PDH_PLA_SCHEDULE_ELAPSED_VAL        ((int32_t)0xC0000BECu)
#define PDH_PLA_NOSTART_VAL                 ((int32_t)0xC0000BEDu)
#define PDH_PLA_FILEPATH_VAL                ((int32_t)0xC0000BF0u)

#define PDH_PLA_INFO_SIZE_X64               0x118u
#define PLA_TIME_INFO_SIZE                  0x10u
#define PDH_TIME_INFO_SIZE                  0x18u
#define PDH_FMT_LARGE_VAL                   0x00000400u

#define PLA_COUNTER_LOG                     0u
#define PLA_TRACE_LOG                       1u
#define PLA_ALERT                           2u

#define PLA_TT_DTYPE_UNITS                  2u
#define PLA_AUTO_MODE_NONE                  0u
#define PLA_AUTO_MODE_AT                    2u
#define PLA_AUTO_MODE_AFTER                 3u

#define PLA_INFO_FLAG_FORMAT                0x00000002u
#define PLA_INFO_FLAG_MAXSIZE               0x00000004u
#define PLA_INFO_FLAG_FILENAME              0x00000010u
#define PLA_INFO_FLAG_AUTOFORMAT            0x00000020u
#define PLA_INFO_FLAG_DATASTORE             0x00000040u
#define PLA_INFO_FLAG_TYPE                  0x00000200u
#define PLA_INFO_FLAG_DEFAULTDIR            0x00002000u
#define PLA_INFO_FLAG_SERIAL                0x00004000u
#define PLA_INFO_FLAG_INTERVAL              0x01000000u
#define PLA_INFO_FLAG_COUNTERS              0x02000000u

#define PLA_FILENAME_CURRENTLOG             0x00000010u
#define SLF_DATA_STORE_SIZE_ONE_K           0x00000004u
#define PAGE_STRIDE                         0x4000u

typedef int32_t (WINAPI *PdhPlaCreateWFn)(LPCWSTR, LPCWSTR, const void *);
typedef int32_t (WINAPI *PdhPlaDeleteWFn)(LPCWSTR, LPCWSTR);
typedef int32_t (WINAPI *PdhPlaGetInfoWFn)(LPCWSTR, LPCWSTR, LPDWORD, void *);
typedef int32_t (WINAPI *PdhPlaSetInfoWFn)(LPCWSTR, LPCWSTR, const void *);
typedef int32_t (WINAPI *PdhPlaRemoveAllItemsWFn)(LPCWSTR, LPCWSTR);
typedef int32_t (WINAPI *PdhPlaScheduleWFn)(LPCWSTR, LPCWSTR, DWORD, const void *);
typedef int32_t (WINAPI *PdhPlaGetLogFileNameWFn)(LPCWSTR, LPCWSTR, const void *, DWORD, LPDWORD, LPWSTR);
typedef int32_t (WINAPI *PdhPlaStartWFn)(LPCWSTR, LPCWSTR);
typedef int32_t (WINAPI *PdhPlaStartAFn)(LPCSTR, LPCSTR);
typedef int32_t (WINAPI *PdhPlaStopWFn)(LPCWSTR, LPCWSTR);
typedef int32_t (WINAPI *PdhPlaStopAFn)(LPCSTR, LPCSTR);

typedef int32_t (WINAPI *PdhGetLogFileTypeWFn)(LPCWSTR, LPDWORD);
typedef int32_t (WINAPI *PdhListLogFileHeaderWFn)(LPCWSTR, LPWSTR, LPDWORD);
typedef int32_t (WINAPI *PdhBindInputDataSourceWFn)(HANDLE *, LPCWSTR);
typedef int32_t (WINAPI *PdhGetDataSourceTimeRangeHFn)(HANDLE, LPDWORD, void *, LPDWORD);
typedef int32_t (WINAPI *PdhOpenQueryHFn)(HANDLE, DWORD_PTR, HANDLE *);
typedef int32_t (WINAPI *PdhAddCounterWFn)(HANDLE, LPCWSTR, DWORD_PTR, HANDLE *);
typedef int32_t (WINAPI *PdhCollectQueryDataFn)(HANDLE);
typedef int32_t (WINAPI *PdhGetFormattedCounterValueFn)(HANDLE, DWORD, LPDWORD, void *);
typedef int32_t (WINAPI *PdhCloseQueryFn)(HANDLE);
typedef int32_t (WINAPI *PdhCloseLogFn)(HANDLE, DWORD);

typedef LONG (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *RegCloseKeyFn)(HKEY);

static void wr_u16(unsigned char *p, size_t off, uint16_t v) { memcpy(p + off, &v, 2); }
static void wr_u32(unsigned char *p, size_t off, uint32_t v) { memcpy(p + off, &v, 4); }
static void wr_i64(unsigned char *p, size_t off, int64_t v)  { memcpy(p + off, &v, 8); }
static void wr_ptr(unsigned char *p, size_t off, const void *v) {
    uintptr_t u = (uintptr_t)v;
    memcpy(p + off, &u, sizeof(u));
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, 4);
    return v;
}
static int64_t rd_i64(const unsigned char *p, size_t off) {
    int64_t v = 0;
    memcpy(&v, p + off, 8);
    return v;
}

static void ascii_to_wide(const char *src, WCHAR *dst, size_t dst_cap) {
    size_t i = 0;
    while (src[i] != '\0' && i + 1 < dst_cap) {
        dst[i] = (WCHAR)(unsigned char)src[i];
        i++;
    }
    dst[i] = 0;
}

static int read_entire_file(LPCWSTR path, char *buf, DWORD cap, DWORD *out_len) {
    HANDLE hf = CreateFileW(
        path,
        GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    if (hf == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD total = 0;
    while (total + 1 < cap) {
        DWORD chunk = 0;
        if (!ReadFile(hf, buf + total, cap - 1 - total, &chunk, NULL)) {
            CloseHandle(hf);
            return 0;
        }
        if (chunk == 0) {
            break;
        }
        total += chunk;
    }
    CloseHandle(hf);
    buf[total] = '\0';
    *out_len = total;
    return 1;
}

static uint32_t query_state(PdhPlaGetInfoWFn get_info, LPCWSTR name) {
    DWORD sz = 0;
    if (get_info(name, NULL, &sz, NULL) != ERROR_SUCCESS || sz < PDH_PLA_INFO_SIZE_X64 || sz > 8192u) {
        return 0xFFFFFFFFu;
    }
    unsigned char buf[8192];
    memset(buf, 0, sz);
    DWORD out_sz = sz;
    if (get_info(name, NULL, &out_sz, buf) != ERROR_SUCCESS) {
        return 0xFFFFFFFFu;
    }
    return rd_u32(buf, 0xA8);
}

static int get_current_log_name(PdhPlaGetLogFileNameWFn get_name, LPCWSTR col, WCHAR *out, DWORD cap) {
    DWORD cch = 0;
    int32_t rc = get_name(col, NULL, NULL, PLA_FILENAME_CURRENTLOG, &cch, NULL);
    if (rc != PDH_INSUFFICIENT_BUFFER_VAL || cch == 0 || cch > cap) {
        return 0;
    }
    DWORD out_cch = cch;
    return get_name(col, NULL, NULL, PLA_FILENAME_CURRENTLOG, &out_cch, out) == ERROR_SUCCESS;
}

int main(void) {
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    HMODULE pdh = LoadLibraryA("pdh.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(k32 != NULL && pdh != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(pdh) && is_port_builtin(adv));

    BIND(pdh, PdhPlaCreateW,               PdhPlaCreateWFn);
    BIND(pdh, PdhPlaDeleteW,               PdhPlaDeleteWFn);
    BIND(pdh, PdhPlaGetInfoW,              PdhPlaGetInfoWFn);
    BIND(pdh, PdhPlaSetInfoW,              PdhPlaSetInfoWFn);
    BIND(pdh, PdhPlaRemoveAllItemsW,       PdhPlaRemoveAllItemsWFn);
    BIND(pdh, PdhPlaScheduleW,             PdhPlaScheduleWFn);
    BIND(pdh, PdhPlaGetLogFileNameW,       PdhPlaGetLogFileNameWFn);
    BIND(pdh, PdhPlaStartW,                PdhPlaStartWFn);
    BIND(pdh, PdhPlaStartA,                PdhPlaStartAFn);
    BIND(pdh, PdhPlaStopW,                 PdhPlaStopWFn);
    BIND(pdh, PdhPlaStopA,                 PdhPlaStopAFn);

    BIND(pdh, PdhGetLogFileTypeW,          PdhGetLogFileTypeWFn);
    BIND(pdh, PdhListLogFileHeaderW,       PdhListLogFileHeaderWFn);
    BIND(pdh, PdhBindInputDataSourceW,     PdhBindInputDataSourceWFn);
    BIND(pdh, PdhGetDataSourceTimeRangeH,  PdhGetDataSourceTimeRangeHFn);
    BIND(pdh, PdhOpenQueryH,               PdhOpenQueryHFn);
    BIND(pdh, PdhAddCounterW,              PdhAddCounterWFn);
    BIND(pdh, PdhCollectQueryData,         PdhCollectQueryDataFn);
    BIND(pdh, PdhGetFormattedCounterValue, PdhGetFormattedCounterValueFn);
    BIND(pdh, PdhCloseQuery,               PdhCloseQueryFn);
    BIND(pdh, PdhCloseLog,                 PdhCloseLogFn);

    BIND(adv, RegOpenKeyExW,               RegOpenKeyExWFn);
    BIND(adv, RegSetValueExW,              RegSetValueExWFn);
    BIND(adv, RegCloseKey,                 RegCloseKeyFn);

    // Guard-page allocation with 0x4000 stride (page 0 RW, page 1 NOACCESS).
    BYTE *guard_pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pages != NULL);
    DWORD old_prot = 0;
    BYTE *boundary = guard_pages + PAGE_STRIDE;
    CHECK(VirtualProtect(boundary, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // Unterminated strings straddling the guard boundary must fail cleanly without faulting.
    boundary[-2] = 'A';
    boundary[-1] = 0;
    CHECK(PdhPlaStartW((LPCWSTR)(const void *)(boundary - 2), NULL) == PDH_INVALID_ARGUMENT_VAL);
    CHECK(PdhPlaStopW((LPCWSTR)(const void *)(boundary - 2), NULL) == PDH_INVALID_ARGUMENT_VAL);
    boundary[-1] = 'A';
    CHECK(PdhPlaStartA((LPCSTR)(boundary - 1), NULL) == PDH_INVALID_ARGUMENT_VAL);
    CHECK(PdhPlaStopA((LPCSTR)(boundary - 1), NULL) == PDH_INVALID_ARGUMENT_VAL);
    CHECK(PdhPlaStartW(L"Col102Guard", (LPCWSTR)(const void *)boundary) == PDH_INVALID_ARGUMENT_VAL);
    CHECK(PdhPlaStopW(L"Col102Guard", (LPCWSTR)(const void *)boundary) == PDH_INVALID_ARGUMENT_VAL);
    CHECK(PdhPlaStartA("Col102Guard", (LPCSTR)boundary) == PDH_INVALID_ARGUMENT_VAL);
    CHECK(PdhPlaStopA("Col102Guard", (LPCSTR)boundary) == PDH_INVALID_ARGUMENT_VAL);

    // Null / empty / remote / missing collection checks.
    CHECK(PdhPlaStartW(NULL, NULL) == PDH_INVALID_ARGUMENT_VAL);
    CHECK(PdhPlaStartW(L"", NULL) == PDH_INVALID_ARGUMENT_VAL);
    CHECK(PdhPlaStartA(NULL, NULL) == PDH_INVALID_ARGUMENT_VAL);
    CHECK(PdhPlaStartA("", NULL) == PDH_INVALID_ARGUMENT_VAL);
    CHECK(PdhPlaStopW(NULL, NULL) == PDH_INVALID_ARGUMENT_VAL);
    CHECK(PdhPlaStopA(NULL, NULL) == PDH_INVALID_ARGUMENT_VAL);
    CHECK(PdhPlaStartW(L"MissingCollect102", L"\\\\nosuch-collect102.invalid") == PDH_CSTATUS_NO_MACHINE_VAL);
    CHECK(PdhPlaStopW(L"MissingCollect102", L"\\\\nosuch-collect102.invalid") == PDH_CSTATUS_NO_MACHINE_VAL);
    CHECK(PdhPlaStartW(L"MissingCollect102", NULL) == PDH_PLA_NOT_FOUND_VAL);
    CHECK(PdhPlaStopW(L"MissingCollect102", NULL) == PDH_PLA_NOT_FOUND_VAL);

    // Create dedicated guest-local temporary working directory.
    DWORD pid = GetCurrentProcessId();
    char temp_a[260];
    DWORD tlen = GetTempPathA((DWORD)sizeof(temp_a), temp_a);
    CHECK(tlen > 0 && tlen < 200);

    char work_dir_a[320];
    WCHAR work_dir_w[320];
    snprintf(work_dir_a, sizeof(work_dir_a), "%szero_collect102_%lu", temp_a, (unsigned long)pid);
    ascii_to_wide(work_dir_a, work_dir_w, 320);
    CHECK(CreateDirectoryW(work_dir_w, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    // =========================================================================
    // 1. Real CSV collection: immediate + periodic sampling, live ownership,
    //    serial progression (StartW/StopW + unaligned StartA/StopA), real
    //    file and PDH query readback.
    // =========================================================================
    {
        char cname_a[64];
        WCHAR cname_w[64];
        snprintf(cname_a, sizeof(cname_a), "ZeroCollect102Csv_%lu", (unsigned long)pid);
        ascii_to_wide(cname_a, cname_w, 64);

        const WCHAR base_w[] = L"guest_csv";
        const WCHAR counters_msz[] = L"\\Memory\\Available Bytes\0\\System\\System Up Time\0";
        unsigned char info[PDH_PLA_INFO_SIZE_X64];
        memset(info, 0, sizeof(info));
        wr_u32(
            info, 0x00,
            PLA_INFO_FLAG_TYPE | PLA_INFO_FLAG_FORMAT | PLA_INFO_FLAG_AUTOFORMAT |
            PLA_INFO_FLAG_SERIAL | PLA_INFO_FLAG_DEFAULTDIR | PLA_INFO_FLAG_FILENAME |
            PLA_INFO_FLAG_INTERVAL | PLA_INFO_FLAG_COUNTERS
        );
        wr_u32(info, 0x18, PLA_COUNTER_LOG);
        wr_ptr(info, 0x30, work_dir_w);
        wr_ptr(info, 0x38, base_w);
        wr_u32(info, 0x48, 0u); // CSV
        wr_u32(info, 0x4C, 1u); // nnnnnn
        wr_u32(info, 0x50, 1u); // serial = 1
        wr_ptr(info, 0xC0, counters_msz);
        // Sample Interval = 1 second (wDataType=UNITS=2, dwValue=1, dwUnit=1).
        wr_u16(info, 0xE0, PLA_TT_DTYPE_UNITS);
        wr_u32(info, 0xE8, 1u);
        wr_u32(info, 0xEC, 1u);

        CHECK(PdhPlaCreateW(cname_w, NULL, info) == ERROR_SUCCESS);
        CHECK(query_state(PdhPlaGetInfoW, cname_w) == 0u);

        // Place wide collection name at an unaligned (odd) byte offset in RW guard page.
        size_t cname_w_bytes = (wcslen(cname_w) + 1u) * sizeof(WCHAR);
        unsigned char *unaligned_w = guard_pages + 1;
        memcpy(unaligned_w, cname_w, cname_w_bytes);

        CHECK(PdhPlaStartW((LPCWSTR)(const void *)unaligned_w, NULL) == ERROR_SUCCESS);
        CHECK(query_state(PdhPlaGetInfoW, cname_w) == 1u);

        // Duplicate start (wide & ANSI) and delete/schedule while live must fail with ALREADY_RUNNING.
        unsigned char zero_sched[PDH_TIME_INFO_SIZE];
        memset(zero_sched, 0, sizeof(zero_sched));
        CHECK(PdhPlaStartW(cname_w, NULL) == PDH_PLA_ALREADY_RUNNING_VAL);
        CHECK(PdhPlaStartA(cname_a, NULL) == PDH_PLA_ALREADY_RUNNING_VAL);
        CHECK(PdhPlaDeleteW(cname_w, NULL) == PDH_PLA_ALREADY_RUNNING_VAL);
        CHECK(PdhPlaScheduleW(cname_w, NULL, PLA_AUTO_MODE_NONE, zero_sched) == PDH_PLA_ALREADY_RUNNING_VAL);

        WCHAR csv1_w[512];
        memset(csv1_w, 0, sizeof(csv1_w));
        CHECK(get_current_log_name(PdhPlaGetLogFileNameW, cname_w, csv1_w, 512u));
        CHECK(wcsstr(csv1_w, L"guest_csv_000001.csv") != NULL);

        // Immediate sample must already exist on disk before waiting.
        char file_buf[8192];
        DWORD file_len = 0;
        CHECK(read_entire_file(csv1_w, file_buf, (DWORD)sizeof(file_buf), &file_len));
        CHECK(file_len > 40u);
        CHECK(strncmp(file_buf, "\"(PDH-CSV 4.0)", 14) == 0);

        // Sleep across one 1-second tick so the background worker writes a periodic sample.
        Sleep(1250);

        CHECK(PdhPlaStopW((LPCWSTR)(const void *)unaligned_w, NULL) == ERROR_SUCCESS);
        CHECK(query_state(PdhPlaGetInfoW, cname_w) == 0u);
        CHECK(PdhPlaStopW(cname_w, NULL) == ERROR_SUCCESS);

        // Read back the closed CSV through real PDH log & query APIs.
        DWORD ftype = 0;
        CHECK(PdhGetLogFileTypeW(csv1_w, &ftype) == ERROR_SUCCESS && ftype == 1u);

        DWORD hdr_cch = 0;
        CHECK(PdhListLogFileHeaderW(csv1_w, NULL, &hdr_cch) == PDH_MORE_DATA_VAL && hdr_cch > 10u && hdr_cch < 2048u);
        WCHAR hdr_w[2048];
        memset(hdr_w, 0, sizeof(hdr_w));
        DWORD out_hdr = hdr_cch;
        CHECK(PdhListLogFileHeaderW(csv1_w, hdr_w, &out_hdr) == ERROR_SUCCESS);
        CHECK(wcslen(hdr_w) > 4u);

        WCHAR msz_src[514];
        memset(msz_src, 0, sizeof(msz_src));
        wcscpy(msz_src, csv1_w);
        HANDLE h_in = NULL;
        CHECK(PdhBindInputDataSourceW(&h_in, msz_src) == ERROR_SUCCESS && h_in != NULL);

        DWORD entries = 0;
        DWORD ti_sz = PDH_TIME_INFO_SIZE;
        unsigned char ti_buf[PDH_TIME_INFO_SIZE];
        memset(ti_buf, 0, sizeof(ti_buf));
        CHECK(PdhGetDataSourceTimeRangeH(h_in, &entries, ti_buf, &ti_sz) == ERROR_SUCCESS);
        CHECK(entries == 1u);
        CHECK(rd_i64(ti_buf, 0x08) >= rd_i64(ti_buf, 0x00));
        CHECK(rd_u32(ti_buf, 0x10) >= 2u);

        HANDLE h_q = NULL, h_c = NULL;
        CHECK(PdhOpenQueryH(h_in, 0, &h_q) == ERROR_SUCCESS && h_q != NULL);
        CHECK(PdhAddCounterW(h_q, L"\\Memory\\Available Bytes", 0, &h_c) == ERROR_SUCCESS && h_c != NULL);
        CHECK(PdhCollectQueryData(h_q) == ERROR_SUCCESS);
        unsigned char fmt_val[16];
        memset(fmt_val, 0, sizeof(fmt_val));
        CHECK(PdhGetFormattedCounterValue(h_c, PDH_FMT_LARGE_VAL, NULL, fmt_val) == ERROR_SUCCESS);
        CHECK(rd_u32(fmt_val, 0) == 0u && rd_i64(fmt_val, 8) > 0);
        CHECK(PdhCloseQuery(h_q) == ERROR_SUCCESS);
        CHECK(PdhCloseLog(h_in, 0) == ERROR_SUCCESS);

        // Second start/stop via ANSI exports placed right before the guard boundary.
        size_t cname_a_bytes = strlen(cname_a) + 1u;
        char *ansi_at_edge = (char *)(boundary - cname_a_bytes);
        memcpy(ansi_at_edge, cname_a, cname_a_bytes);

        CHECK(PdhPlaStartA(ansi_at_edge, NULL) == ERROR_SUCCESS);
        CHECK(query_state(PdhPlaGetInfoW, cname_w) == 1u);
        WCHAR csv2_w[512];
        memset(csv2_w, 0, sizeof(csv2_w));
        CHECK(get_current_log_name(PdhPlaGetLogFileNameW, cname_w, csv2_w, 512u));
        CHECK(wcsstr(csv2_w, L"guest_csv_000002.csv") != NULL);
        CHECK(PdhPlaStopA(ansi_at_edge, NULL) == ERROR_SUCCESS);
        CHECK(query_state(PdhPlaGetInfoW, cname_w) == 0u);

        DWORD csv2_len = 0;
        CHECK(read_entire_file(csv2_w, file_buf, (DWORD)sizeof(file_buf), &csv2_len));
        CHECK(csv2_len > 40u && strncmp(file_buf, "\"(PDH-CSV 4.0)", 14) == 0);

        CHECK(DeleteFileW(csv1_w));
        CHECK(DeleteFileW(csv2_w));
        CHECK(PdhPlaDeleteW(cname_w, NULL) == ERROR_SUCCESS);
    }

    // =========================================================================
    // 2. Real TSV collection + safe exclusive creation + error cleanup
    // =========================================================================
    {
        char cname_a[64];
        WCHAR cname_w[64];
        snprintf(cname_a, sizeof(cname_a), "ZeroCollect102Tsv_%lu", (unsigned long)pid);
        ascii_to_wide(cname_a, cname_w, 64);

        const WCHAR base_w[] = L"fixed_tsv";
        const WCHAR counters_msz[] = L"\\Memory\\Available MBytes\0";
        unsigned char info[PDH_PLA_INFO_SIZE_X64];
        memset(info, 0, sizeof(info));
        wr_u32(
            info, 0x00,
            PLA_INFO_FLAG_TYPE | PLA_INFO_FLAG_FORMAT | PLA_INFO_FLAG_AUTOFORMAT |
            PLA_INFO_FLAG_DEFAULTDIR | PLA_INFO_FLAG_FILENAME | PLA_INFO_FLAG_COUNTERS
        );
        wr_u32(info, 0x18, PLA_COUNTER_LOG);
        wr_ptr(info, 0x30, work_dir_w);
        wr_ptr(info, 0x38, base_w);
        wr_u32(info, 0x48, 1u);         // TSV
        wr_u32(info, 0x4C, 0xFFFFFFFFu); // fixed name, no auto suffix
        wr_ptr(info, 0xC0, counters_msz);

        CHECK(PdhPlaCreateW(cname_w, NULL, info) == ERROR_SUCCESS);
        CHECK(PdhPlaStartW(cname_w, NULL) == ERROR_SUCCESS);

        WCHAR tsv_w[512];
        memset(tsv_w, 0, sizeof(tsv_w));
        CHECK(get_current_log_name(PdhPlaGetLogFileNameW, cname_w, tsv_w, 512u));
        CHECK(wcsstr(tsv_w, L"fixed_tsv.tsv") != NULL);
        CHECK(PdhPlaStopW(cname_w, NULL) == ERROR_SUCCESS);

        char tsv_before[4096];
        DWORD tsv_len = 0;
        CHECK(read_entire_file(tsv_w, tsv_before, (DWORD)sizeof(tsv_before), &tsv_len));
        CHECK(tsv_len > 30u && strncmp(tsv_before, "\"(PDH-TSV 4.0)", 14) == 0);
        CHECK(strchr(tsv_before, '\t') != NULL);

        DWORD ftype = 0;
        CHECK(PdhGetLogFileTypeW(tsv_w, &ftype) == ERROR_SUCCESS && ftype == 2u);

        // Second start on same fixed filename fails exclusively without overwriting.
        CHECK(PdhPlaStartW(cname_w, NULL) == PDH_FILE_ALREADY_EXISTS_VAL);
        CHECK(query_state(PdhPlaGetInfoW, cname_w) == 0u);
        char tsv_after[4096];
        DWORD tsv_after_len = 0;
        CHECK(read_entire_file(tsv_w, tsv_after, (DWORD)sizeof(tsv_after), &tsv_after_len));
        CHECK(tsv_after_len == tsv_len && memcmp(tsv_before, tsv_after, tsv_len) == 0);

        CHECK(DeleteFileW(tsv_w));
        CHECK(PdhPlaDeleteW(cname_w, NULL) == ERROR_SUCCESS);

        // Immediate write error cleanup: 1 KB cap with 30 counters overflows first sample
        // -> LOG_FILE_TOO_SMALL and newly created file is unlinked cleanly.
        char small_a[64];
        WCHAR small_w[64];
        snprintf(small_a, sizeof(small_a), "ZeroCollect102Small_%lu", (unsigned long)pid);
        ascii_to_wide(small_a, small_w, 64);

        WCHAR many_msz[1024];
        size_t pos = 0;
        const WCHAR one_ctr[] = L"\\Memory\\Available Bytes";
        size_t one_len = wcslen(one_ctr);
        for (int i = 0; i < 30; i++) {
            memcpy(many_msz + pos, one_ctr, (one_len + 1u) * sizeof(WCHAR));
            pos += one_len + 1u;
        }
        many_msz[pos] = 0;

        unsigned char sinfo[PDH_PLA_INFO_SIZE_X64];
        memset(sinfo, 0, sizeof(sinfo));
        wr_u32(
            sinfo, 0x00,
            PLA_INFO_FLAG_TYPE | PLA_INFO_FLAG_FORMAT | PLA_INFO_FLAG_AUTOFORMAT |
            PLA_INFO_FLAG_DATASTORE | PLA_INFO_FLAG_MAXSIZE |
            PLA_INFO_FLAG_DEFAULTDIR | PLA_INFO_FLAG_FILENAME | PLA_INFO_FLAG_COUNTERS
        );
        wr_u32(sinfo, 0x18, PLA_COUNTER_LOG);
        wr_u32(sinfo, 0x1C, 1u); // 1 KB
        wr_ptr(sinfo, 0x30, work_dir_w);
        wr_ptr(sinfo, 0x38, L"overflow_cleanup");
        wr_u32(sinfo, 0x48, 0u);
        wr_u32(sinfo, 0x4C, 0xFFFFFFFFu);
        wr_u32(sinfo, 0x60, SLF_DATA_STORE_SIZE_ONE_K);
        wr_ptr(sinfo, 0xC0, many_msz);

        CHECK(PdhPlaCreateW(small_w, NULL, sinfo) == ERROR_SUCCESS);
        CHECK(PdhPlaStartW(small_w, NULL) == PDH_LOG_FILE_TOO_SMALL_VAL);
        CHECK(query_state(PdhPlaGetInfoW, small_w) == 0u);

        char ov_a[400];
        WCHAR ov_w[400];
        snprintf(ov_a, sizeof(ov_a), "%s\\overflow_cleanup.csv", work_dir_a);
        ascii_to_wide(ov_a, ov_w, 400);
        CHECK(GetFileAttributesW(ov_w) == INVALID_FILE_ATTRIBUTES);
        CHECK(PdhPlaDeleteW(small_w, NULL) == ERROR_SUCCESS);
    }

    // =========================================================================
    // 3. Reject unsupported types, formats, schedules, credentials, paths, and
    //    counters with zero fake state transitions.
    // =========================================================================
    {
        // Trace & Alert types rejected.
        char trace_a[64], alert_a[64];
        WCHAR trace_w[64], alert_w[64];
        snprintf(trace_a, sizeof(trace_a), "ZeroCollect102Trace_%lu", (unsigned long)pid);
        snprintf(alert_a, sizeof(alert_a), "ZeroCollect102Alert_%lu", (unsigned long)pid);
        ascii_to_wide(trace_a, trace_w, 64);
        ascii_to_wide(alert_a, alert_w, 64);

        unsigned char tinfo[PDH_PLA_INFO_SIZE_X64];
        memset(tinfo, 0, sizeof(tinfo));
        wr_u32(tinfo, 0x00, PLA_INFO_FLAG_TYPE | PLA_INFO_FLAG_FORMAT);
        wr_u32(tinfo, 0x18, PLA_TRACE_LOG);
        wr_u32(tinfo, 0x48, 4u);
        CHECK(PdhPlaCreateW(trace_w, NULL, tinfo) == ERROR_SUCCESS);
        CHECK(PdhPlaStartW(trace_w, NULL) == PDH_NOT_IMPLEMENTED_VAL);
        CHECK(query_state(PdhPlaGetInfoW, trace_w) == 0u);
        CHECK(PdhPlaDeleteW(trace_w, NULL) == ERROR_SUCCESS);

        memset(tinfo, 0, sizeof(tinfo));
        wr_u32(tinfo, 0x00, PLA_INFO_FLAG_TYPE);
        wr_u32(tinfo, 0x18, PLA_ALERT);
        CHECK(PdhPlaCreateW(alert_w, NULL, tinfo) == ERROR_SUCCESS);
        CHECK(PdhPlaStartW(alert_w, NULL) == PDH_NOT_IMPLEMENTED_VAL);
        CHECK(query_state(PdhPlaGetInfoW, alert_w) == 0u);
        CHECK(PdhPlaDeleteW(alert_w, NULL) == ERROR_SUCCESS);

        // Counter log negative matrix.
        char neg_a[64];
        WCHAR neg_w[64];
        snprintf(neg_a, sizeof(neg_a), "ZeroCollect102Neg_%lu", (unsigned long)pid);
        ascii_to_wide(neg_a, neg_w, 64);

        const WCHAR ok_ctr[] = L"\\Memory\\Available Bytes\0";
        unsigned char ninfo[PDH_PLA_INFO_SIZE_X64];
        memset(ninfo, 0, sizeof(ninfo));
        wr_u32(
            ninfo, 0x00,
            PLA_INFO_FLAG_TYPE | PLA_INFO_FLAG_FORMAT | PLA_INFO_FLAG_AUTOFORMAT |
            PLA_INFO_FLAG_DEFAULTDIR | PLA_INFO_FLAG_FILENAME | PLA_INFO_FLAG_COUNTERS
        );
        wr_u32(ninfo, 0x18, PLA_COUNTER_LOG);
        wr_ptr(ninfo, 0x30, work_dir_w);
        wr_ptr(ninfo, 0x38, L"neg_file");
        wr_u32(ninfo, 0x48, 2u); // BLG unsupported
        wr_u32(ninfo, 0x4C, 1u);
        wr_ptr(ninfo, 0xC0, ok_ctr);
        CHECK(PdhPlaCreateW(neg_w, NULL, ninfo) == ERROR_SUCCESS);
        CHECK(PdhPlaStartW(neg_w, NULL) == PDH_NOT_IMPLEMENTED_VAL);
        CHECK(query_state(PdhPlaGetInfoW, neg_w) == 0u);

        // Switch to CSV for schedule/credential/path/counter checks.
        unsigned char upd[PDH_PLA_INFO_SIZE_X64];
        memset(upd, 0, sizeof(upd));
        wr_u32(upd, 0x00, PLA_INFO_FLAG_FORMAT);
        wr_u32(upd, 0x48, 0u);
        CHECK(PdhPlaSetInfoW(neg_w, NULL, upd) == ERROR_SUCCESS);

        // Elapsed AT stop schedule -> PDH_PLA_ERROR_SCHEDULE_ELAPSED (0xC0000BEC).
        SYSTEMTIME st;
        FILETIME ft;
        GetLocalTime(&st);
        CHECK(SystemTimeToFileTime(&st, &ft));
        int64_t now_ft = ((int64_t)ft.dwHighDateTime << 32) | (int64_t)ft.dwLowDateTime;

        unsigned char sched[PDH_TIME_INFO_SIZE];
        memset(sched, 0, sizeof(sched));
        wr_i64(sched, 0x08, now_ft - 600000000LL);
        CHECK(PdhPlaScheduleW(neg_w, NULL, PLA_AUTO_MODE_AT, sched) == ERROR_SUCCESS);
        CHECK(PdhPlaStartW(neg_w, NULL) == PDH_PLA_SCHEDULE_ELAPSED_VAL);

        // Future AT stop schedule -> PDH_NOT_IMPLEMENTED.
        wr_i64(sched, 0x08, now_ft + 600000000LL);
        CHECK(PdhPlaScheduleW(neg_w, NULL, PLA_AUTO_MODE_AT, sched) == ERROR_SUCCESS);
        CHECK(PdhPlaStartW(neg_w, NULL) == PDH_NOT_IMPLEMENTED_VAL);

        // AFTER stop schedule -> PDH_NOT_IMPLEMENTED.
        memset(sched, 0, sizeof(sched));
        wr_i64(sched, 0x08, 10LL);
        wr_u32(sched, 0x10, 1u);
        CHECK(PdhPlaScheduleW(neg_w, NULL, PLA_AUTO_MODE_AFTER, sched) == ERROR_SUCCESS);
        CHECK(PdhPlaStartW(neg_w, NULL) == PDH_NOT_IMPLEMENTED_VAL);

        // Reset schedule to NONE.
        memset(sched, 0, sizeof(sched));
        CHECK(PdhPlaScheduleW(neg_w, NULL, PLA_AUTO_MODE_NONE, sched) == ERROR_SUCCESS);

        // Non-default Run As credential in collection key -> PDH_ACCESS_DENIED.
        char reg_path_a[256];
        WCHAR reg_path_w[256];
        snprintf(
            reg_path_a,
            sizeof(reg_path_a),
            "System\\CurrentControlSet\\Services\\SysmonLog\\Log Queries\\%s",
            neg_a
        );
        ascii_to_wide(reg_path_a, reg_path_w, 256);
        HKEY hcol = NULL;
        CHECK(RegOpenKeyExW(HKEY_LOCAL_MACHINE, reg_path_w, 0, KEY_ALL_ACCESS, &hcol) == ERROR_SUCCESS);
        const WCHAR bad_user[] = L"CONTOSO\\NonDefaultSvc";
        const WCHAR clr_user[] = L"";
        CHECK(RegSetValueExW(hcol, L"Run As", 0, REG_SZ, (const BYTE *)bad_user, (DWORD)sizeof(bad_user)) == ERROR_SUCCESS);
        CHECK(PdhPlaStartW(neg_w, NULL) == PDH_ACCESS_DENIED_VAL);
        CHECK(RegSetValueExW(hcol, L"Run As", 0, REG_SZ, (const BYTE *)clr_user, (DWORD)sizeof(clr_user)) == ERROR_SUCCESS);
        RegCloseKey(hcol);

        // Unsafe / missing / traversal paths -> PDH_PLA_ERROR_FILEPATH.
        char miss_dir_a[360];
        WCHAR miss_dir_w[360];
        snprintf(miss_dir_a, sizeof(miss_dir_a), "%s\\missing_sub", work_dir_a);
        ascii_to_wide(miss_dir_a, miss_dir_w, 360);

        const WCHAR *bad_dirs[3];
        bad_dirs[0] = miss_dir_w;
        bad_dirs[1] = L"\\\\server\\share";
        bad_dirs[2] = L"Z:\\tmp";
        for (int i = 0; i < 3; i++) {
            memset(upd, 0, sizeof(upd));
            wr_u32(upd, 0x00, PLA_INFO_FLAG_DEFAULTDIR);
            wr_ptr(upd, 0x30, bad_dirs[i]);
            CHECK(PdhPlaSetInfoW(neg_w, NULL, upd) == ERROR_SUCCESS);
            CHECK(PdhPlaStartW(neg_w, NULL) == PDH_PLA_FILEPATH_VAL);
            CHECK(query_state(PdhPlaGetInfoW, neg_w) == 0u);
        }

        // Base-name traversal rejected.
        memset(upd, 0, sizeof(upd));
        wr_u32(upd, 0x00, PLA_INFO_FLAG_DEFAULTDIR | PLA_INFO_FLAG_FILENAME);
        wr_ptr(upd, 0x30, work_dir_w);
        wr_ptr(upd, 0x38, L"..\\escape");
        CHECK(PdhPlaSetInfoW(neg_w, NULL, upd) == ERROR_SUCCESS);
        CHECK(PdhPlaStartW(neg_w, NULL) == PDH_PLA_FILEPATH_VAL);

        wr_ptr(upd, 0x38, L"neg_file");
        CHECK(PdhPlaSetInfoW(neg_w, NULL, upd) == ERROR_SUCCESS);

        // Unknown counter object rejected with PDH_CSTATUS_NO_OBJECT.
        const WCHAR bad_ctr[] = L"\\NoSuchObj102\\Foo\0";
        memset(upd, 0, sizeof(upd));
        wr_u32(upd, 0x00, PLA_INFO_FLAG_COUNTERS);
        wr_ptr(upd, 0xC0, bad_ctr);
        CHECK(PdhPlaSetInfoW(neg_w, NULL, upd) == ERROR_SUCCESS);
        CHECK(PdhPlaStartW(neg_w, NULL) == PDH_CSTATUS_NO_OBJECT_VAL);

        // Empty counter list rejected with PDH_PLA_ERROR_NOSTART.
        CHECK(PdhPlaRemoveAllItemsW(neg_w, NULL) == ERROR_SUCCESS);
        CHECK(PdhPlaStartW(neg_w, NULL) == PDH_PLA_NOSTART_VAL);
        CHECK(query_state(PdhPlaGetInfoW, neg_w) == 0u);

        CHECK(PdhPlaDeleteW(neg_w, NULL) == ERROR_SUCCESS);
    }

    CHECK(RemoveDirectoryW(work_dir_w));
    CHECK(VirtualFree(guard_pages, 0, MEM_RELEASE));

    puts("PASS zero_collect102");
    return 0;
}
