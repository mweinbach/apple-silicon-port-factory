// Dynamic Win64 guest test for verified historical pdh.dll legacy log and
// Performance Logs and Alerts (PLA) exports (Server 2003 SP2 x64 5.2.3790.4471
// MSDL 49B0C91891000 + XP SP3 x86 5.1.2600.5512 MSDL 4802A10156000).
// Strictly guest-local; restores all temporary files, registry keys/values,
// and temporary SCM services before exiting.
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
#define PDH_NO_DATA_VAL                     ((int32_t)0x800007D5u)
#define PDH_INVALID_HANDLE_VAL              ((int32_t)0xC0000BBCu)
#define PDH_INVALID_ARGUMENT_VAL            ((int32_t)0xC0000BBDu)
#define PDH_INSUFFICIENT_BUFFER_VAL         ((int32_t)0xC0000BC2u)
#define PDH_UNABLE_READ_NAME_STRINGS_VAL    ((int32_t)0xC0000BC3u)
#define PDH_FILE_NOT_FOUND_VAL              ((int32_t)0xC0000BD1u)
#define PDH_NOT_IMPLEMENTED_VAL             ((int32_t)0xC0000BD3u)
#define PDH_UNKNOWN_LOGSVC_COMMAND_VAL      ((int32_t)0xC0000BD7u)
#define PDH_LOGSVC_QUERY_NOT_FOUND_VAL      ((int32_t)0xC0000BD8u)
#define PDH_ACCESS_DENIED_VAL               ((int32_t)0xC0000BDBu)
#define PDH_PLA_ERROR_SCHEDULE_OVERLAP_VAL  ((int32_t)0xC0000BE9u)
#define PDH_PLA_ERROR_SCHEDULE_ELAPSED_VAL  ((int32_t)0xC0000BEAu)
#define PDH_PLA_ERROR_NOSTART_VAL           ((int32_t)0xC0000BEBu)
#define PDH_PLA_COLLECTION_EXISTS_VAL       ((int32_t)0xC0000BEEu)
#define PDH_PLA_ERROR_TYPE_MISMATCH_VAL     ((int32_t)0xC0000BEFu)
#define PDH_PLA_VALIDATION_WARNING_VAL      ((int32_t)0x80000BF3u)
#define PDH_PLA_VALIDATION_ERROR_VAL        ((int32_t)0xC0000BF4u)

#define PDH_RELOG_INFO_SIZE_X64             0x40u
#define PDH_LOGSVC_QUERY_INFO_SIZE_X64      0x60u
#define PDH_PLA_INFO_SIZE_X64               0x118u
#define PLA_TIME_INFO_SIZE                  0x10u
#define PDH_TIME_INFO_SIZE                  0x18u
#define PDH_PLA_VERSION_SIZE                0x10u
#define PDH_PLA_ITEM_SIZE_X64               0x20u

#define PLA_COUNTER_LOG                     0u
#define PLA_TRACE_LOG                       1u

#define PLA_TT_DTYPE_DATETIME               1u
#define PLA_TT_DTYPE_UNITS                  2u
#define PLA_TT_TTYPE_START                  1u
#define PLA_TT_TTYPE_STOP                   2u

#define PLA_AUTO_MODE_NONE                  0u
#define PLA_AUTO_MODE_AT                    2u
#define PLA_AUTO_MODE_AFTER                 3u

#define PLA_INFO_FLAG_FORMAT                0x00000002u
#define PLA_INFO_FLAG_FILENAME              0x00000010u
#define PLA_INFO_FLAG_AUTOFORMAT            0x00000020u
#define PLA_INFO_FLAG_TYPE                  0x00000200u
#define PLA_INFO_FLAG_START                 0x00000400u
#define PLA_INFO_FLAG_STOP                  0x00000800u
#define PLA_INFO_FLAG_DEFAULTDIR            0x00002000u
#define PLA_INFO_FLAG_SERIAL                0x00004000u
#define PLA_INFO_FLAG_SQLNAME               0x00008000u
#define PLA_INFO_FLAG_COUNTERS              0x02000000u

typedef int32_t (WINAPI *PdhOpenQueryWFn)(LPCWSTR, DWORD_PTR, HANDLE *);
typedef int32_t (WINAPI *PdhAddCounterWFn)(HANDLE, LPCWSTR, DWORD_PTR, HANDLE *);
typedef int32_t (WINAPI *PdhOpenLogWFn)(LPCWSTR, DWORD, LPDWORD, HANDLE, DWORD, LPCWSTR, HANDLE *);
typedef int32_t (WINAPI *PdhUpdateLogWFn)(HANDLE, LPCWSTR);
typedef int32_t (WINAPI *PdhCloseLogFn)(HANDLE, DWORD);
typedef int32_t (WINAPI *PdhCloseQueryFn)(HANDLE);
typedef int32_t (WINAPI *PdhBindInputDataSourceWFn)(HANDLE *, LPCWSTR);
typedef int32_t (WINAPI *PdhOpenQueryHFn)(HANDLE, DWORD_PTR, HANDLE *);

typedef int32_t (WINAPI *PdhListLogFileHeaderWFn)(LPCWSTR, LPWSTR, LPDWORD);
typedef int32_t (WINAPI *PdhListLogFileHeaderAFn)(LPCSTR, LPSTR, LPDWORD);
typedef int32_t (WINAPI *PdhRelogWFn)(HANDLE, void *);
typedef int32_t (WINAPI *PdhRelogAFn)(HANDLE, void *);
typedef int32_t (WINAPI *PdhLogServiceControlWFn)(LPCWSTR, LPCWSTR, DWORD, void *, LPDWORD);
typedef int32_t (WINAPI *PdhLogServiceControlAFn)(LPCSTR, LPCSTR, DWORD, void *, LPDWORD);
typedef int32_t (WINAPI *PdhLogServiceCommandWFn)(LPCWSTR, LPCWSTR, DWORD, LPDWORD);
typedef int32_t (WINAPI *PdhLogServiceCommandAFn)(LPCSTR, LPCSTR, DWORD, LPDWORD);

typedef int32_t (WINAPI *PlaTimeInfoToMilliSecondsFn)(const void *, uint64_t *);
typedef int32_t (WINAPI *PdhiPlaFormatBlanksWFn)(LPCWSTR, LPWSTR);
typedef int32_t (WINAPI *PdhiPlaGetVersionFn)(LPCWSTR, void *);
typedef int32_t (WINAPI *PdhiPla2003SP1InstalledFn)(LPCWSTR, BOOL *);

typedef int32_t (WINAPI *PdhPlaValidateInfoWFn)(LPCWSTR, LPCWSTR, const void *);
typedef int32_t (WINAPI *PdhPlaCreateWFn)(LPCWSTR, LPCWSTR, const void *);
typedef int32_t (WINAPI *PdhPlaDeleteWFn)(LPCWSTR, LPCWSTR);
typedef int32_t (WINAPI *PdhPlaDeleteAFn)(LPCSTR, LPCSTR);
typedef int32_t (WINAPI *PdhPlaEnumCollectionsWFn)(LPCWSTR, LPDWORD, LPWSTR);
typedef int32_t (WINAPI *PdhPlaGetInfoWFn)(LPCWSTR, LPCWSTR, LPDWORD, void *);
typedef int32_t (WINAPI *PdhPlaSetInfoWFn)(LPCWSTR, LPCWSTR, const void *);
typedef int32_t (WINAPI *PdhPlaAddItemWFn)(LPCWSTR, LPCWSTR, const void *);
typedef int32_t (WINAPI *PdhPlaSetItemListWFn)(LPCWSTR, LPCWSTR, const void *);
typedef int32_t (WINAPI *PdhPlaRemoveAllItemsWFn)(LPCWSTR, LPCWSTR);
typedef int32_t (WINAPI *PdhPlaRemoveAllItemsAFn)(LPCSTR, LPCSTR);
typedef int32_t (WINAPI *PdhPlaScheduleWFn)(LPCWSTR, LPCWSTR, DWORD, const void *);
typedef int32_t (WINAPI *PdhPlaScheduleAFn)(LPCSTR, LPCSTR, DWORD, const void *);
typedef int32_t (WINAPI *PdhPlaGetScheduleWFn)(LPCWSTR, LPCWSTR, LPDWORD, LPDWORD, void *);
typedef int32_t (WINAPI *PdhPlaGetLogFileNameWFn)(LPCWSTR, LPCWSTR, const void *, DWORD, LPDWORD, LPWSTR);
typedef int32_t (WINAPI *PdhPlaSetRunAsWFn)(LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR);
typedef int32_t (WINAPI *PdhiPlaSetRunAsFn)(LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR);

typedef LONG (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *RegQueryValueExWFn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegDeleteKeyWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegCloseKeyFn)(HKEY);
typedef HANDLE (WINAPI *OpenSCManagerWFn)(LPCWSTR, LPCWSTR, DWORD);
typedef HANDLE (WINAPI *OpenServiceWFn)(HANDLE, LPCWSTR, DWORD);
typedef HANDLE (WINAPI *CreateServiceWFn)(
    HANDLE, LPCWSTR, LPCWSTR, DWORD, DWORD, DWORD, DWORD,
    LPCWSTR, LPCWSTR, LPDWORD, LPCWSTR, LPCWSTR, LPCWSTR);
typedef BOOL (WINAPI *DeleteServiceFn)(HANDLE);
typedef BOOL (WINAPI *CloseServiceHandleFn)(HANDLE);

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
static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, 8);
    return v;
}
static int64_t rd_i64(const unsigned char *p, size_t off) {
    int64_t v = 0;
    memcpy(&v, p + off, 8);
    return v;
}
static uintptr_t rd_uptr(const unsigned char *p, size_t off) {
    uintptr_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint32_t g_relog_cb_calls = 0;
static uint32_t g_relog_cb_bad_action = 0;
static uint32_t g_relog_cb_bad_progress = 0;

static DWORD WINAPI relog_status_cb(DWORD dwAction, double dProgress) {
    g_relog_cb_calls++;
    if (dwAction != 1u) {
        g_relog_cb_bad_action++;
    }
    if (!(dProgress >= 0.0 && dProgress <= 1.0)) {
        g_relog_cb_bad_progress++;
    }
    return ERROR_SUCCESS;
}

static size_t count_multisz_w(const unsigned char *raw, size_t max_units) {
    size_t pos = 0;
    size_t count = 0;
    while (pos < max_units) {
        uint16_t u = 0;
        memcpy(&u, raw + pos * 2, 2);
        if (u == 0) {
            break;
        }
        count++;
        while (pos < max_units) {
            memcpy(&u, raw + pos * 2, 2);
            pos++;
            if (u == 0) {
                break;
            }
        }
    }
    return count;
}

static int multisz_w_contains(const unsigned char *raw, size_t max_units, const WCHAR *needle) {
    size_t nlen = wcslen(needle);
    size_t pos = 0;
    while (pos < max_units) {
        uint16_t u = 0;
        memcpy(&u, raw + pos * 2, 2);
        if (u == 0) {
            break;
        }
        size_t start = pos;
        while (pos < max_units) {
            memcpy(&u, raw + pos * 2, 2);
            if (u == 0) {
                break;
            }
            pos++;
        }
        size_t len = pos - start;
        if (len == nlen) {
            int match = 1;
            for (size_t i = 0; i < nlen; i++) {
                uint16_t ch = 0;
                memcpy(&ch, raw + (start + i) * 2, 2);
                if (ch != (uint16_t)needle[i]) {
                    match = 0;
                    break;
                }
            }
            if (match) {
                return 1;
            }
        }
        if (pos < max_units) {
            pos++;
        }
    }
    return 0;
}

static size_t count_multisz_a(const unsigned char *raw, size_t max_bytes) {
    size_t pos = 0;
    size_t count = 0;
    while (pos < max_bytes && raw[pos] != 0) {
        count++;
        while (pos < max_bytes && raw[pos] != 0) {
            pos++;
        }
        if (pos < max_bytes) {
            pos++;
        }
    }
    return count;
}

static void ascii_to_wide(const char *src, WCHAR *dst, size_t dst_cap) {
    size_t i = 0;
    while (src[i] != '\0' && i + 1 < dst_cap) {
        dst[i] = (WCHAR)(unsigned char)src[i];
        i++;
    }
    dst[i] = 0;
}

typedef struct {
    int present;
    DWORD type;
    DWORD cb;
    unsigned char data[256];
} saved_reg_val;

static void save_reg_value(
    RegQueryValueExWFn pQuery,
    HKEY hkey,
    LPCWSTR name,
    saved_reg_val *out
) {
    memset(out, 0, sizeof(*out));
    out->cb = (DWORD)sizeof(out->data);
    if (pQuery(hkey, name, NULL, &out->type, out->data, &out->cb) == ERROR_SUCCESS) {
        out->present = 1;
    }
}

static void restore_reg_value(
    RegSetValueExWFn pSet,
    RegDeleteValueWFn pDel,
    HKEY hkey,
    LPCWSTR name,
    const saved_reg_val *saved
) {
    if (saved->present) {
        pSet(hkey, name, 0, saved->type, saved->data, saved->cb);
    } else {
        pDel(hkey, name);
    }
}

int main(void) {
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    HMODULE pdh = LoadLibraryA("pdh.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(k32 != NULL && pdh != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(pdh) && is_port_builtin(adv));

    // Producer / consumer PDH APIs.
    BIND(pdh, PdhOpenQueryW,             PdhOpenQueryWFn);
    BIND(pdh, PdhAddCounterW,            PdhAddCounterWFn);
    BIND(pdh, PdhOpenLogW,               PdhOpenLogWFn);
    BIND(pdh, PdhUpdateLogW,             PdhUpdateLogWFn);
    BIND(pdh, PdhCloseLog,               PdhCloseLogFn);
    BIND(pdh, PdhCloseQuery,             PdhCloseQueryFn);
    BIND(pdh, PdhBindInputDataSourceW,   PdhBindInputDataSourceWFn);
    BIND(pdh, PdhOpenQueryH,             PdhOpenQueryHFn);

    // All 34 newly implemented historical PDH / PLA exports.
    BIND(pdh, PdhListLogFileHeaderW,     PdhListLogFileHeaderWFn);
    BIND(pdh, PdhListLogFileHeaderA,     PdhListLogFileHeaderAFn);
    BIND(pdh, PdhRelogW,                 PdhRelogWFn);
    BIND(pdh, PdhRelogA,                 PdhRelogAFn);
    BIND(pdh, PdhLogServiceControlW,     PdhLogServiceControlWFn);
    BIND(pdh, PdhLogServiceControlA,     PdhLogServiceControlAFn);
    BIND(pdh, PdhLogServiceCommandW,     PdhLogServiceCommandWFn);
    BIND(pdh, PdhLogServiceCommandA,     PdhLogServiceCommandAFn);
    BIND(pdh, PlaTimeInfoToMilliSeconds, PlaTimeInfoToMilliSecondsFn);
    BIND(pdh, PdhiPlaFormatBlanksW,      PdhiPlaFormatBlanksWFn);
    BIND(pdh, PdhiPlaGetVersion,         PdhiPlaGetVersionFn);
    BIND(pdh, PdhiPla2003SP1Installed,   PdhiPla2003SP1InstalledFn);
    BIND(pdh, PdhPlaValidateInfoW,       PdhPlaValidateInfoWFn);
    BIND(pdh, PdhPlaCreateW,             PdhPlaCreateWFn);
    BIND(pdh, PdhPlaDeleteW,             PdhPlaDeleteWFn);
    BIND(pdh, PdhPlaDeleteA,             PdhPlaDeleteAFn);
    BIND(pdh, PdhPlaEnumCollectionsW,    PdhPlaEnumCollectionsWFn);
    BIND(pdh, PdhPlaGetInfoW,            PdhPlaGetInfoWFn);
    BIND(pdh, PdhPlaSetInfoW,            PdhPlaSetInfoWFn);
    BIND(pdh, PdhPlaAddItemW,            PdhPlaAddItemWFn);
    BIND(pdh, PdhPlaSetItemListW,        PdhPlaSetItemListWFn);
    BIND(pdh, PdhPlaRemoveAllItemsW,     PdhPlaRemoveAllItemsWFn);
    BIND(pdh, PdhPlaRemoveAllItemsA,     PdhPlaRemoveAllItemsAFn);
    BIND(pdh, PdhPlaScheduleW,           PdhPlaScheduleWFn);
    BIND(pdh, PdhPlaScheduleA,           PdhPlaScheduleAFn);
    BIND(pdh, PdhPlaGetScheduleW,        PdhPlaGetScheduleWFn);
    BIND(pdh, PdhPlaGetLogFileNameW,     PdhPlaGetLogFileNameWFn);
    BIND(pdh, PdhPlaSetRunAsW,           PdhPlaSetRunAsWFn);
    BIND(pdh, PdhiPlaSetRunAs,           PdhiPlaSetRunAsFn);

    // Registry and SCM APIs from advapi32.dll.
    BIND(adv, RegCreateKeyExW,           RegCreateKeyExWFn);
    BIND(adv, RegOpenKeyExW,             RegOpenKeyExWFn);
    BIND(adv, RegQueryValueExW,          RegQueryValueExWFn);
    BIND(adv, RegSetValueExW,            RegSetValueExWFn);
    BIND(adv, RegDeleteValueW,           RegDeleteValueWFn);
    BIND(adv, RegDeleteKeyW,             RegDeleteKeyWFn);
    BIND(adv, RegCloseKey,               RegCloseKeyFn);
    BIND(adv, OpenSCManagerW,            OpenSCManagerWFn);
    BIND(adv, OpenServiceW,              OpenServiceWFn);
    BIND(adv, CreateServiceW,            CreateServiceWFn);
    BIND(adv, DeleteService,             DeleteServiceFn);
    BIND(adv, CloseServiceHandle,        CloseServiceHandleFn);

    DWORD pid = GetCurrentProcessId();

    // =========================================================================
    // 1 & 2. PdhListLogFileHeaderW/A and PdhRelogW/A on real local CSV/TSV logs
    // =========================================================================
    {
        char temp_dir[260];
        DWORD tlen = GetTempPathA((DWORD)sizeof(temp_dir), temp_dir);
        CHECK(tlen > 0 && tlen < 200);

        char src_a[320], out_tsv_a[320], out_csv_a[320], miss_a[320];
        WCHAR src_w[320], out_tsv_w[320], out_csv_w[320], miss_w[320];
        snprintf(src_a, sizeof(src_a), "%spdh_perf75_src_%lu.csv", temp_dir, (unsigned long)pid);
        snprintf(out_tsv_a, sizeof(out_tsv_a), "%spdh_perf75_out_%lu.tsv", temp_dir, (unsigned long)pid);
        snprintf(out_csv_a, sizeof(out_csv_a), "%spdh_perf75_outa_%lu.csv", temp_dir, (unsigned long)pid);
        snprintf(miss_a, sizeof(miss_a), "%spdh_perf75_missing_%lu.csv", temp_dir, (unsigned long)pid);
        ascii_to_wide(src_a, src_w, 320);
        ascii_to_wide(out_tsv_a, out_tsv_w, 320);
        ascii_to_wide(out_csv_a, out_csv_w, 320);
        ascii_to_wide(miss_a, miss_w, 320);

        HANDLE live_q = NULL, c_mem = NULL, c_up = NULL, h_wr = NULL;
        CHECK(PdhOpenQueryW(NULL, 0, &live_q) == ERROR_SUCCESS);
        CHECK(PdhAddCounterW(live_q, L"\\Memory\\Available Bytes", 0, &c_mem) == ERROR_SUCCESS);
        CHECK(PdhAddCounterW(live_q, L"\\System\\System Up Time", 0, &c_up) == ERROR_SUCCESS);
        DWORD log_type = 1u; // CSV
        CHECK(PdhOpenLogW(src_w, 0x00020002u, &log_type, live_q, 0, NULL, &h_wr) == ERROR_SUCCESS);
        for (int i = 0; i < 4; i++) {
            CHECK(PdhUpdateLogW(h_wr, NULL) == ERROR_SUCCESS);
            // The CSV format records milliseconds. Keep the first stamp unique
            // so an inclusive [first, first] range selects exactly one row.
            if (i == 0) Sleep(20);
        }
        CHECK(PdhCloseLog(h_wr, 0) == ERROR_SUCCESS);
        CHECK(PdhCloseQuery(live_q) == ERROR_SUCCESS);

        // PdhListLogFileHeaderW: probe + unaligned output + negative checks.
        DWORD cch_w = 0;
        CHECK(PdhListLogFileHeaderW(src_w, NULL, &cch_w) == PDH_MORE_DATA_VAL);
        CHECK(cch_w > 10 && cch_w < 2048);
        unsigned char hdr_slab_w[4096];
        memset(hdr_slab_w, 0xAA, sizeof(hdr_slab_w));
        DWORD out_cch_w = cch_w;
        CHECK(PdhListLogFileHeaderW(src_w, (LPWSTR)(void *)(hdr_slab_w + 1), &out_cch_w) == ERROR_SUCCESS);
        CHECK(hdr_slab_w[0] == 0xAA && hdr_slab_w[1 + (size_t)cch_w * 2] == 0xAA);
        CHECK(count_multisz_w(hdr_slab_w + 1, cch_w) == 2);

        // Extract first counter path from header for binding the relog query.
        WCHAR first_counter[256];
        memset(first_counter, 0, sizeof(first_counter));
        for (size_t i = 0; i < 255 && i < (size_t)cch_w; i++) {
            uint16_t u = 0;
            memcpy(&u, hdr_slab_w + 1 + i * 2, 2);
            first_counter[i] = (WCHAR)u;
            if (u == 0) {
                break;
            }
        }
        CHECK(wcslen(first_counter) > 4);

        // PdhListLogFileHeaderA: probe + unaligned output + negative checks.
        DWORD cch_a = 0;
        CHECK(PdhListLogFileHeaderA(src_a, NULL, &cch_a) == PDH_MORE_DATA_VAL);
        CHECK(cch_a > 10 && cch_a < 2048);
        unsigned char hdr_slab_a[2060];
        memset(hdr_slab_a, 0xBB, sizeof(hdr_slab_a));
        DWORD out_cch_a = cch_a;
        CHECK(PdhListLogFileHeaderA(src_a, (LPSTR)(hdr_slab_a + 1), &out_cch_a) == ERROR_SUCCESS);
        CHECK(hdr_slab_a[0] == 0xBB && hdr_slab_a[1 + (size_t)cch_a] == 0xBB);
        CHECK(count_multisz_a(hdr_slab_a + 1, cch_a) == 2);

        DWORD bad_sz = 16;
        CHECK(PdhListLogFileHeaderW(NULL, NULL, &cch_w) == PDH_INVALID_ARGUMENT_VAL);
        CHECK(PdhListLogFileHeaderW(src_w, NULL, NULL) == PDH_INVALID_ARGUMENT_VAL);
        CHECK(PdhListLogFileHeaderW(src_w, NULL, &bad_sz) == PDH_INVALID_ARGUMENT_VAL);
        CHECK(PdhListLogFileHeaderW(miss_w, NULL, &cch_w) == PDH_FILE_NOT_FOUND_VAL);
        CHECK(PdhListLogFileHeaderA(miss_a, NULL, &cch_a) == PDH_FILE_NOT_FOUND_VAL);

        // Bind input CSV as data source.
        WCHAR src_msz[322];
        memset(src_msz, 0, sizeof(src_msz));
        wcscpy(src_msz, src_w);
        HANDLE h_in = NULL;
        CHECK(PdhBindInputDataSourceW(&h_in, src_msz) == ERROR_SUCCESS);
        CHECK(h_in != NULL);

        // Unaligned PDH_RELOG_INFO_W with sentinels.
        unsigned char relog_slab[PDH_RELOG_INFO_SIZE_X64 + 2];
        memset(relog_slab, 0x55, sizeof(relog_slab));
        unsigned char *ri = relog_slab + 1;
        memset(ri, 0, PDH_RELOG_INFO_SIZE_X64);
        wr_ptr(ri, 0x00, out_tsv_w);
        wr_u32(ri, 0x08, 2u);          // TSV
        wr_u32(ri, 0x0C, 0x00020002u); // WRITE | CREATE_ALWAYS
        wr_u32(ri, 0x20, 2u);          // stride = 2 (4 samples -> 2 written)
        wr_ptr(ri, 0x30, (const void *)relog_status_cb);

        // Negative: no bound query yet, zero handle, NULL info.
        CHECK(PdhRelogW(h_in, ri) == PDH_NO_DATA_VAL);
        CHECK(PdhRelogW(NULL, ri) == PDH_INVALID_HANDLE_VAL);
        CHECK(PdhRelogW(h_in, NULL) == PDH_INVALID_ARGUMENT_VAL);
        CHECK(PdhRelogA(NULL, ri) == PDH_INVALID_HANDLE_VAL);
        CHECK(PdhRelogA(h_in, NULL) == PDH_INVALID_ARGUMENT_VAL);

        // Bind query with 1 counter and relog CSV -> TSV with status callback.
        HANDLE q_in = NULL, c_in = NULL;
        CHECK(PdhOpenQueryH(h_in, 0, &q_in) == ERROR_SUCCESS);
        CHECK(PdhAddCounterW(q_in, first_counter, 0, &c_in) == ERROR_SUCCESS);

        g_relog_cb_calls = 0;
        g_relog_cb_bad_action = 0;
        g_relog_cb_bad_progress = 0;
        CHECK(PdhRelogW(h_in, ri) == ERROR_SUCCESS);
        CHECK(relog_slab[0] == 0x55 && relog_slab[sizeof(relog_slab) - 1] == 0x55);
        CHECK(rd_u32(ri, 0x20) == 2u);
        CHECK(g_relog_cb_calls >= 1u);
        CHECK(g_relog_cb_bad_action == 0u && g_relog_cb_bad_progress == 0u);

        // Verify relogged TSV header has exactly 1 counter.
        DWORD tsv_cch = 0;
        CHECK(PdhListLogFileHeaderW(out_tsv_w, NULL, &tsv_cch) == PDH_MORE_DATA_VAL);
        unsigned char tsv_hdr[2048];
        CHECK(tsv_cch * 2 < sizeof(tsv_hdr));
        CHECK(PdhListLogFileHeaderW(out_tsv_w, (LPWSTR)(void *)tsv_hdr, &tsv_cch) == ERROR_SUCCESS);
        CHECK(count_multisz_w(tsv_hdr, tsv_cch) == 1);

        // Negative: inverted time range StartTime > EndTime (derived from actual log bounds).
        int64_t log_start = rd_i64(ri, 0x10);
        int64_t log_end = rd_i64(ri, 0x18);
        unsigned char bad_ri[PDH_RELOG_INFO_SIZE_X64];
        memset(bad_ri, 0, sizeof(bad_ri));
        wr_ptr(bad_ri, 0x00, out_tsv_w);
        wr_u32(bad_ri, 0x08, 2u);
        wr_u32(bad_ri, 0x0C, 0x00020002u);
        wr_i64(bad_ri, 0x10, log_end + 10000000LL);
        wr_i64(bad_ri, 0x18, log_start);
        CHECK(PdhRelogW(h_in, bad_ri) == PDH_INVALID_ARGUMENT_VAL);
        tsv_cch = 0;
        CHECK(PdhListLogFileHeaderW(out_tsv_w, NULL, &tsv_cch) == PDH_MORE_DATA_VAL);
        wr_i64(bad_ri, 0x10, log_start);
        wr_ptr(bad_ri, 0x30, bad_ri);
        CHECK(PdhRelogW(h_in, bad_ri) == PDH_INVALID_ARGUMENT_VAL);
        wr_ptr(bad_ri, 0x30, NULL);
        CHECK(PdhRelogW(h_in, bad_ri) == ERROR_SUCCESS);
        CHECK(rd_u32(bad_ri, 0x20) == 1u);

        // PdhRelogA: relog CSV -> second CSV with stride 1 (all 4 samples).
        unsigned char relog_a_slab[PDH_RELOG_INFO_SIZE_X64 + 2];
        memset(relog_a_slab, 0x44, sizeof(relog_a_slab));
        unsigned char *ria = relog_a_slab + 1;
        memset(ria, 0, PDH_RELOG_INFO_SIZE_X64);
        wr_ptr(ria, 0x00, out_csv_a);
        wr_u32(ria, 0x08, 1u);          // CSV
        wr_u32(ria, 0x0C, 0x00020002u);
        wr_u32(ria, 0x20, 1u);
        CHECK(PdhRelogA(h_in, ria) == ERROR_SUCCESS);
        CHECK(relog_a_slab[0] == 0x44 && relog_a_slab[sizeof(relog_a_slab) - 1] == 0x44);
        CHECK(rd_u32(ria, 0x20) == 4u);

        DWORD csv_a_cch = 0;
        CHECK(PdhListLogFileHeaderA(out_csv_a, NULL, &csv_a_cch) == PDH_MORE_DATA_VAL);
        unsigned char csv_a_hdr[2048];
        CHECK(csv_a_cch < sizeof(csv_a_hdr));
        CHECK(PdhListLogFileHeaderA(out_csv_a, (LPSTR)csv_a_hdr, &csv_a_cch) == ERROR_SUCCESS);
        CHECK(count_multisz_a(csv_a_hdr, csv_a_cch) == 1);

        CHECK(PdhCloseQuery(q_in) == ERROR_SUCCESS);
        CHECK(PdhCloseLog(h_in, 0) == ERROR_SUCCESS);
        DeleteFileW(src_w);
        DeleteFileW(out_tsv_w);
        DeleteFileW(out_csv_w);
    }

    // =========================================================================
    // 3. PdhLogServiceControlW/A and PdhLogServiceCommandW/A
    // =========================================================================
    {
        char qname_a[64];
        char full_key_a[256];
        WCHAR qname_w[64];
        WCHAR full_key[256];
        snprintf(qname_a, sizeof(qname_a), "ZeroPerf75Pdl_%lu", (unsigned long)pid);
        ascii_to_wide(qname_a, qname_w, 64);
        snprintf(
            full_key_a, sizeof(full_key_a),
            "SYSTEM\\CurrentControlSet\\Services\\PerfDataLog\\Log Queries\\%s",
            qname_a
        );
        ascii_to_wide(full_key_a, full_key, 256);

        HKEY hq = NULL;
        DWORD disp = 0;
        CHECK(RegCreateKeyExW(
            HKEY_LOCAL_MACHINE, full_key, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hq, &disp
        ) == ERROR_SUCCESS);

        DWORD v_type = 1u, v_int = 15u, v_afmt = 2u, v_units = 3u;
        const WCHAR v_dir[] = L"C:\\PerfLogs";
        const WCHAR v_base[] = L"pdl_guest";
        const WCHAR v_cnt[] = L"\\Memory\\Available Bytes\0";
        CHECK(RegSetValueExW(hq, L"Log File Type", 0, REG_DWORD, (const BYTE *)&v_type, 4) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(hq, L"Auto Name Interval", 0, REG_DWORD, (const BYTE *)&v_int, 4) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(hq, L"Log File Auto Format", 0, REG_DWORD, (const BYTE *)&v_afmt, 4) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(hq, L"Auto Rename Units", 0, REG_DWORD, (const BYTE *)&v_units, 4) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(hq, L"Log Default Directory", 0, REG_SZ, (const BYTE *)v_dir, (DWORD)sizeof(v_dir)) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(hq, L"Base Filename", 0, REG_SZ, (const BYTE *)v_base, (DWORD)sizeof(v_base)) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(hq, L"Counter List", 0, REG_MULTI_SZ, (const BYTE *)v_cnt, (DWORD)sizeof(v_cnt)) == ERROR_SUCCESS);
        RegCloseKey(hq);

        // PdhLogServiceControlW: probe + unaligned full read.
        DWORD sz_w = 0;
        CHECK(PdhLogServiceControlW(NULL, qname_w, 0x400u, NULL, &sz_w) == PDH_MORE_DATA_VAL);
        CHECK(sz_w > PDH_LOGSVC_QUERY_INFO_SIZE_X64 && sz_w < 2048u);
        unsigned char ctrl_slab_w[2060];
        memset(ctrl_slab_w, 0x66, sizeof(ctrl_slab_w));
        DWORD out_sz_w = sz_w;
        CHECK(PdhLogServiceControlW(NULL, qname_w, 0x400u, ctrl_slab_w + 1, &out_sz_w) == ERROR_SUCCESS);
        CHECK(ctrl_slab_w[0] == 0x66 && ctrl_slab_w[1 + (size_t)sz_w] == 0x66);
        CHECK(rd_u32(ctrl_slab_w + 1, 0x00) == sz_w);
        CHECK(rd_u32(ctrl_slab_w + 1, 0x28) == 1u);
        CHECK(rd_u32(ctrl_slab_w + 1, 0x30) == 15u);
        CHECK(rd_u32(ctrl_slab_w + 1, 0x34) == 3u);
        CHECK(rd_u32(ctrl_slab_w + 1, 0x48) == 2u);
        CHECK(rd_uptr(ctrl_slab_w + 1, 0x18) != 0);
        CHECK(rd_uptr(ctrl_slab_w + 1, 0x20) != 0);
        CHECK(rd_uptr(ctrl_slab_w + 1, 0x40) != 0);

        // PdhLogServiceControlA: probe + unaligned full read.
        DWORD sz_a = 0;
        CHECK(PdhLogServiceControlA(NULL, qname_a, 0x400u, NULL, &sz_a) == PDH_MORE_DATA_VAL);
        CHECK(sz_a > PDH_LOGSVC_QUERY_INFO_SIZE_X64 && sz_a < 2048u);
        unsigned char ctrl_slab_a[2060];
        memset(ctrl_slab_a, 0x77, sizeof(ctrl_slab_a));
        DWORD out_sz_a = sz_a;
        CHECK(PdhLogServiceControlA(NULL, qname_a, 0x400u, ctrl_slab_a + 1, &out_sz_a) == ERROR_SUCCESS);
        CHECK(ctrl_slab_a[0] == 0x77 && ctrl_slab_a[1 + (size_t)sz_a] == 0x77);
        CHECK(rd_u32(ctrl_slab_a + 1, 0x28) == 1u);
        CHECK(strcmp((const char *)rd_uptr(ctrl_slab_a + 1, 0x20), "pdl_guest") == 0);

        // Negative checks for PdhLogServiceControlW/A.
        CHECK(PdhLogServiceControlW(NULL, qname_w, 0x100u, ctrl_slab_w + 1, &out_sz_w) == PDH_NOT_IMPLEMENTED_VAL);
        CHECK(PdhLogServiceControlA(NULL, qname_a, 0x200u, ctrl_slab_a + 1, &out_sz_a) == PDH_NOT_IMPLEMENTED_VAL);
        CHECK(PdhLogServiceControlW(NULL, qname_w, 0x000u, ctrl_slab_w + 1, &out_sz_w) == PDH_INVALID_ARGUMENT_VAL);
        CHECK(PdhLogServiceControlW(NULL, L"NoSuchPdlQuery75", 0x400u, NULL, &sz_w) == PDH_LOGSVC_QUERY_NOT_FOUND_VAL);
        CHECK(PdhLogServiceControlW(L"\\\\nosuch-pdl-host", qname_w, 0x400u, NULL, &sz_w) == PDH_UNABLE_READ_NAME_STRINGS_VAL);
        CHECK(PdhLogServiceControlW(NULL, qname_w, 0x400u, NULL, NULL) == PDH_INVALID_ARGUMENT_VAL);

        // PdhLogServiceCommandW/A against guest SCM PerfDataLog service.
        HANDLE scm = OpenSCManagerW(NULL, NULL, KEY_ALL_ACCESS);
        CHECK(scm != NULL);
        int created_svc = 0;
        HANDLE svc = OpenServiceW(scm, L"PerfDataLog", KEY_ALL_ACCESS);
        if (svc == NULL) {
            svc = CreateServiceW(
                scm, L"PerfDataLog", L"PerfDataLog", KEY_ALL_ACCESS,
                0x10u, 3u, 1u, L"C:\\Windows\\System32\\smlogsvc.exe",
                NULL, NULL, NULL, NULL, NULL
            );
            CHECK(svc != NULL);
            created_svc = 1;
        }

        unsigned char st_slab[6];
        memset(st_slab, 0x33, sizeof(st_slab));
        CHECK(PdhLogServiceCommandW(NULL, NULL, 0x00u, (LPDWORD)(void *)(st_slab + 1)) == ERROR_SUCCESS);
        CHECK(st_slab[0] == 0x33 && st_slab[5] == 0x33);
        CHECK(rd_u32(st_slab + 1, 0) == 0x2000u);

        memset(st_slab, 0x22, sizeof(st_slab));
        CHECK(PdhLogServiceCommandA(NULL, NULL, 0x00u, (LPDWORD)(void *)(st_slab + 1)) == ERROR_SUCCESS);
        CHECK(st_slab[0] == 0x22 && st_slab[5] == 0x22);
        CHECK(rd_u32(st_slab + 1, 0) == 0x2000u);

        DWORD cmd_st = 0;
        CHECK(PdhLogServiceCommandW(NULL, NULL, 0x02u, &cmd_st) == PDH_NOT_IMPLEMENTED_VAL);
        CHECK(PdhLogServiceCommandA(NULL, NULL, 0x02u, &cmd_st) == PDH_NOT_IMPLEMENTED_VAL);
        CHECK(PdhLogServiceCommandW(NULL, NULL, 0x01u, &cmd_st) == PDH_UNKNOWN_LOGSVC_COMMAND_VAL);
        CHECK(PdhLogServiceCommandW(L"\\\\nosuch-pdl-host", NULL, 0x00u, &cmd_st) == PDH_CSTATUS_NO_MACHINE_VAL);

        if (created_svc) {
            DeleteService(svc);
        }
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);

        HKEY hroot = NULL;
        if (RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                L"SYSTEM\\CurrentControlSet\\Services\\PerfDataLog\\Log Queries",
                0, KEY_ALL_ACCESS, &hroot) == ERROR_SUCCESS) {
            RegDeleteKeyW(hroot, qname_w);
            RegCloseKey(hroot);
        }
    }

    // =========================================================================
    // 4. PLA helpers & version: PlaTimeInfoToMilliSeconds, PdhiPlaGetVersion,
    //    PdhiPla2003SP1Installed, PdhiPlaFormatBlanksW
    // =========================================================================
    {
        unsigned char ti_slab[PLA_TIME_INFO_SIZE + 2];
        unsigned char ms_slab[10];
        const uint32_t units[4] = { 1u, 2u, 3u, 4u };
        const uint64_t expected_ms[4] = { 5000ULL, 180000ULL, 7200000ULL, 86400000ULL };
        const uint32_t vals[4] = { 5u, 3u, 2u, 1u };
        for (int i = 0; i < 4; i++) {
            memset(ti_slab, 0xCC, sizeof(ti_slab));
            memset(ms_slab, 0xDD, sizeof(ms_slab));
            unsigned char *tp = ti_slab + 1;
            wr_u16(tp, 0x00, PLA_TT_DTYPE_UNITS);
            wr_u16(tp, 0x02, PLA_TT_TTYPE_STOP);
            wr_u32(tp, 0x04, PLA_AUTO_MODE_AFTER);
            wr_u32(tp, 0x08, vals[i]);
            wr_u32(tp, 0x0C, units[i]);
            CHECK(PlaTimeInfoToMilliSeconds(tp, (uint64_t *)(void *)(ms_slab + 1)) == ERROR_SUCCESS);
            CHECK(ms_slab[0] == 0xDD && ms_slab[9] == 0xDD);
            CHECK(rd_u64(ms_slab + 1, 0) == expected_ms[i]);
        }

        // Negative: DATETIME type rejected, NULL pointers rejected.
        unsigned char bad_ti[PLA_TIME_INFO_SIZE];
        memset(bad_ti, 0, sizeof(bad_ti));
        wr_u16(bad_ti, 0x00, PLA_TT_DTYPE_DATETIME);
        uint64_t dummy_ms = 0;
        CHECK(PlaTimeInfoToMilliSeconds(bad_ti, &dummy_ms) == PDH_INVALID_ARGUMENT_VAL);
        CHECK(PlaTimeInfoToMilliSeconds(NULL, &dummy_ms) == PDH_INVALID_ARGUMENT_VAL);
        CHECK(PlaTimeInfoToMilliSeconds(bad_ti, NULL) == PDH_INVALID_ARGUMENT_VAL);
    }

    // Save pre-existing registry state before PLA tests and restore at end.
    HKEY h_cv = NULL, h_sm = NULL, h_qroot = NULL;
    DWORD disp_tmp = 0;
    CHECK(RegCreateKeyExW(
        HKEY_LOCAL_MACHINE, L"Software\\Microsoft\\Windows NT\\CurrentVersion",
        0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_cv, &disp_tmp
    ) == ERROR_SUCCESS);
    CHECK(RegCreateKeyExW(
        HKEY_LOCAL_MACHINE, L"System\\CurrentControlSet\\Services\\SysmonLog",
        0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_sm, &disp_tmp
    ) == ERROR_SUCCESS);
    CHECK(RegCreateKeyExW(
        HKEY_LOCAL_MACHINE, L"System\\CurrentControlSet\\Services\\SysmonLog\\Log Queries",
        0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_qroot, &disp_tmp
    ) == ERROR_SUCCESS);

    saved_reg_val saved_ver, saved_bld, saved_cfg, saved_rb;
    save_reg_value(RegQueryValueExW, h_cv, L"CurrentVersion", &saved_ver);
    save_reg_value(RegQueryValueExW, h_cv, L"CurrentBuildNumber", &saved_bld);
    save_reg_value(RegQueryValueExW, h_qroot, L"Configuration", &saved_cfg);
    save_reg_value(RegQueryValueExW, h_sm, L"Replace Blanks", &saved_rb);

    {
        const WCHAR ver_str[] = L"5.2";
        const WCHAR bld_str[] = L"3790";
        const WCHAR rb_str[] = L"_";
        DWORD cfg_on = 1u, cfg_off = 0u;
        CHECK(RegSetValueExW(h_cv, L"CurrentVersion", 0, REG_SZ, (const BYTE *)ver_str, (DWORD)sizeof(ver_str)) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(h_cv, L"CurrentBuildNumber", 0, REG_SZ, (const BYTE *)bld_str, (DWORD)sizeof(bld_str)) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(h_qroot, L"Configuration", 0, REG_DWORD, (const BYTE *)&cfg_on, 4) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(h_sm, L"Replace Blanks", 0, REG_SZ, (const BYTE *)rb_str, (DWORD)sizeof(rb_str)) == ERROR_SUCCESS);

        unsigned char ver_slab[PDH_PLA_VERSION_SIZE + 2];
        memset(ver_slab, 0xEE, sizeof(ver_slab));
        CHECK(PdhiPlaGetVersion(NULL, ver_slab + 1) == ERROR_SUCCESS);
        CHECK(ver_slab[0] == 0xEE && ver_slab[sizeof(ver_slab) - 1] == 0xEE);
        CHECK(rd_u32(ver_slab + 1, 0x00) == 5u);
        CHECK(rd_u32(ver_slab + 1, 0x08) == 3790u);
        CHECK(PdhiPlaGetVersion(L"\\\\nosuch-pla-host", ver_slab + 1) == PDH_CSTATUS_NO_MACHINE_VAL);
        CHECK(PdhiPlaGetVersion(NULL, NULL) == PDH_INVALID_ARGUMENT_VAL);

        BOOL sp1 = FALSE;
        CHECK(PdhiPla2003SP1Installed(NULL, &sp1) == ERROR_SUCCESS);
        CHECK(sp1 == TRUE);
        CHECK(RegSetValueExW(h_qroot, L"Configuration", 0, REG_DWORD, (const BYTE *)&cfg_off, 4) == ERROR_SUCCESS);
        CHECK(PdhiPla2003SP1Installed(NULL, &sp1) == ERROR_SUCCESS);
        CHECK(sp1 == FALSE);
        CHECK(PdhiPla2003SP1Installed(NULL, NULL) == PDH_INVALID_ARGUMENT_VAL);
        CHECK(PdhiPla2003SP1Installed(L"\\\\nosuch-pla-host", &sp1) == PDH_CSTATUS_NO_MACHINE_VAL);

        WCHAR blanks[32];
        wcscpy(blanks, L"alpha beta gamma");
        CHECK(PdhiPlaFormatBlanksW(NULL, blanks) == ERROR_SUCCESS);
        CHECK(wcscmp(blanks, L"alpha_beta_gamma") == 0);
        CHECK(PdhiPlaFormatBlanksW(NULL, NULL) == ERROR_SUCCESS);
        CHECK(PdhiPlaFormatBlanksW(L"\\\\nosuch-pla-host", blanks) == PDH_CSTATUS_NO_MACHINE_VAL);

        // =====================================================================
        // 5. PLA Collection Lifecycle, Info, Validation, Items, Schedule,
        //    Filename, RunAs
        // =====================================================================
        char cname_a[64];
        WCHAR cname_w[64];
        snprintf(cname_a, sizeof(cname_a), "ZeroPerf75Col_%lu", (unsigned long)pid);
        ascii_to_wide(cname_a, cname_w, 64);

        const WCHAR dir_w[] = L"C:\\PerfLogs";
        const WCHAR base_w[] = L"my log";
        const WCHAR init_cnt[] = L"\\Memory\\Available Bytes\0";

        unsigned char info_slab[PDH_PLA_INFO_SIZE_X64 + 2];
        memset(info_slab, 0x99, sizeof(info_slab));
        unsigned char *pi = info_slab + 1;
        memset(pi, 0, PDH_PLA_INFO_SIZE_X64);
        wr_u32(
            pi, 0x00,
            PLA_INFO_FLAG_TYPE | PLA_INFO_FLAG_FORMAT | PLA_INFO_FLAG_AUTOFORMAT |
            PLA_INFO_FLAG_SERIAL | PLA_INFO_FLAG_DEFAULTDIR | PLA_INFO_FLAG_FILENAME |
            PLA_INFO_FLAG_COUNTERS
        );
        wr_u32(pi, 0x18, PLA_COUNTER_LOG);
        wr_ptr(pi, 0x30, dir_w);
        wr_ptr(pi, 0x38, base_w);
        wr_u32(pi, 0x48, 0u);  // CSV
        wr_u32(pi, 0x4C, 1u);  // nnnnnn
        wr_u32(pi, 0x50, 42u); // serial
        wr_ptr(pi, 0xC0, init_cnt);

        CHECK(PdhPlaValidateInfoW(cname_w, NULL, pi) == ERROR_SUCCESS);

        // Validation warning & error negative paths.
        unsigned char warn_info[PDH_PLA_INFO_SIZE_X64];
        const WCHAR warn_cnt[] = L"BadCounterPath\0";
        memset(warn_info, 0, sizeof(warn_info));
        wr_u32(warn_info, 0x00, PLA_INFO_FLAG_TYPE | PLA_INFO_FLAG_COUNTERS);
        wr_u32(warn_info, 0x18, PLA_COUNTER_LOG);
        wr_ptr(warn_info, 0xC0, warn_cnt);
        CHECK(PdhPlaValidateInfoW(cname_w, NULL, warn_info) == PDH_PLA_VALIDATION_WARNING_VAL);

        unsigned char err_info[PDH_PLA_INFO_SIZE_X64];
        memset(err_info, 0, sizeof(err_info));
        wr_u32(err_info, 0x00, PLA_INFO_FLAG_TYPE | PLA_INFO_FLAG_FORMAT);
        wr_u32(err_info, 0x18, PLA_COUNTER_LOG);
        wr_u32(err_info, 0x48, 4u); // ETL invalid for counter log
        CHECK(PdhPlaValidateInfoW(cname_w, NULL, err_info) == PDH_PLA_VALIDATION_ERROR_VAL);

        // Start > Stop validation error.
        unsigned char elap_info[PDH_PLA_INFO_SIZE_X64];
        memset(elap_info, 0, sizeof(elap_info));
        wr_u32(elap_info, 0x00, PLA_INFO_FLAG_START | PLA_INFO_FLAG_STOP);
        wr_u16(elap_info, 0x68, PLA_TT_DTYPE_DATETIME);
        wr_i64(elap_info, 0x70, 140000000000000000LL);
        wr_u16(elap_info, 0x78, PLA_TT_DTYPE_DATETIME);
        wr_i64(elap_info, 0x80, 130000000000000000LL);
        CHECK(PdhPlaValidateInfoW(cname_w, NULL, elap_info) == PDH_PLA_ERROR_SCHEDULE_ELAPSED_VAL);

        // Create collection + duplicate / invalid-name negative paths.
        CHECK(PdhPlaCreateW(cname_w, NULL, pi) == ERROR_SUCCESS);
        CHECK(info_slab[0] == 0x99 && info_slab[sizeof(info_slab) - 1] == 0x99);
        CHECK(PdhPlaCreateW(cname_w, NULL, pi) == PDH_PLA_COLLECTION_EXISTS_VAL);
        CHECK(PdhPlaCreateW(L"bad\\name", NULL, pi) == PDH_INVALID_ARGUMENT_VAL);
        CHECK(PdhPlaCreateW(cname_w, NULL, NULL) == PDH_INVALID_ARGUMENT_VAL);

        // EnumCollections: NULL probe + unaligned buffer read.
        DWORD enum_cch = 0;
        CHECK(PdhPlaEnumCollectionsW(NULL, &enum_cch, NULL) == PDH_INSUFFICIENT_BUFFER_VAL);
        CHECK(enum_cch > 4 && enum_cch < 4096);
        unsigned char enum_slab[8200];
        memset(enum_slab, 0xAA, sizeof(enum_slab));
        DWORD out_enum_cch = enum_cch;
        CHECK(PdhPlaEnumCollectionsW(NULL, &out_enum_cch, (LPWSTR)(void *)(enum_slab + 1)) == ERROR_SUCCESS);
        CHECK(enum_slab[0] == 0xAA && enum_slab[1 + (size_t)enum_cch * 2] == 0xAA);
        CHECK(multisz_w_contains(enum_slab + 1, enum_cch, cname_w));

        // GetInfo: NULL probe returns ERROR_SUCCESS; short non-NULL returns INSUFFICIENT_BUFFER; unaligned read succeeds.
        DWORD info_sz = 0;
        CHECK(PdhPlaGetInfoW(cname_w, NULL, &info_sz, NULL) == ERROR_SUCCESS);
        CHECK(info_sz >= PDH_PLA_INFO_SIZE_X64 && info_sz < 4096u);
        DWORD short_sz = 8u;
        unsigned char short_buf[8];
        memset(short_buf, 0, sizeof(short_buf));
        CHECK(PdhPlaGetInfoW(cname_w, NULL, &short_sz, short_buf) == PDH_INSUFFICIENT_BUFFER_VAL);
        CHECK(short_sz == info_sz);
        unsigned char got_slab[4100];
        memset(got_slab, 0x88, sizeof(got_slab));
        memset(got_slab + 1, 0, info_sz); // dwMask == 0 requests all fields; guard sentinels stay 0x88
        DWORD out_info_sz = info_sz;
        CHECK(PdhPlaGetInfoW(cname_w, NULL, &out_info_sz, got_slab + 1) == ERROR_SUCCESS);
        CHECK(got_slab[0] == 0x88 && got_slab[1 + (size_t)info_sz] == 0x88);
        CHECK(rd_u32(got_slab + 1, 0x18) == PLA_COUNTER_LOG);
        CHECK(rd_u32(got_slab + 1, 0x48) == 0u);
        CHECK(rd_u32(got_slab + 1, 0x50) == 42u);

        // SetInfo updates serial to 88 and rejects invalid format.
        unsigned char upd[PDH_PLA_INFO_SIZE_X64];
        memset(upd, 0, sizeof(upd));
        wr_u32(upd, 0x00, PLA_INFO_FLAG_SERIAL);
        wr_u32(upd, 0x50, 88u);
        CHECK(PdhPlaSetInfoW(cname_w, NULL, upd) == ERROR_SUCCESS);
        CHECK(PdhPlaSetInfoW(cname_w, NULL, err_info) == PDH_PLA_VALIDATION_ERROR_VAL);
        CHECK(PdhPlaSetInfoW(L"NoSuchPlaCol75", NULL, upd) == PDH_PLA_ERROR_NOSTART_VAL);

        // GetLogFileName: NULL probe + unaligned formatted output + SQL format via caller pInfo.
        DWORD fn_cch = 0;
        CHECK(PdhPlaGetLogFileNameW(cname_w, NULL, NULL, 0, &fn_cch, NULL) == PDH_INSUFFICIENT_BUFFER_VAL);
        CHECK(fn_cch > 10 && fn_cch < 256);
        unsigned char fn_slab[520];
        memset(fn_slab, 0x77, sizeof(fn_slab));
        DWORD out_fn_cch = fn_cch;
        CHECK(PdhPlaGetLogFileNameW(cname_w, NULL, NULL, 0, &out_fn_cch, (LPWSTR)(void *)(fn_slab + 1)) == ERROR_SUCCESS);
        CHECK(fn_slab[0] == 0x77 && fn_slab[1 + (size_t)fn_cch * 2] == 0x77);
        WCHAR fn_copy[256];
        memset(fn_copy, 0, sizeof(fn_copy));
        memcpy(fn_copy, fn_slab + 1, (size_t)fn_cch * 2);
        CHECK(wcscmp(fn_copy, L"C:\\PerfLogs\\my_log_000088.csv") == 0);

        unsigned char sql_info[PDH_PLA_INFO_SIZE_X64];
        memset(sql_info, 0, sizeof(sql_info));
        wr_u32(sql_info, 0x00, PLA_INFO_FLAG_TYPE | PLA_INFO_FLAG_FORMAT | PLA_INFO_FLAG_SQLNAME | PLA_INFO_FLAG_FILENAME);
        wr_u32(sql_info, 0x18, PLA_COUNTER_LOG);
        wr_u32(sql_info, 0x48, 6u); // SQL
        wr_ptr(sql_info, 0x40, L"MyDSN");
        wr_ptr(sql_info, 0x38, L"sqlbase");
        DWORD sql_cch = 64;
        WCHAR sql_out[64];
        CHECK(PdhPlaGetLogFileNameW(NULL, NULL, sql_info, 0, &sql_cch, sql_out) == ERROR_SUCCESS);
        CHECK(wcscmp(sql_out, L"SQL:MyDSN!sqlbase") == 0);

        // AddItem, SetItemList, RemoveAllItemsW/A (+ type mismatch negative path).
        unsigned char item_slab[PDH_PLA_ITEM_SIZE_X64 + 2];
        memset(item_slab, 0x66, sizeof(item_slab));
        unsigned char *it = item_slab + 1;
        memset(it, 0, PDH_PLA_ITEM_SIZE_X64);
        wr_u32(it, 0x00, PLA_COUNTER_LOG);
        wr_ptr(it, 0x08, L"\\System\\System Up Time");
        CHECK(PdhPlaAddItemW(cname_w, NULL, it) == ERROR_SUCCESS);
        CHECK(item_slab[0] == 0x66 && item_slab[sizeof(item_slab) - 1] == 0x66);

        const WCHAR item_list_msz[] = L"\\Memory\\Available Bytes\0\\System\\System Up Time\0";
        wr_ptr(it, 0x08, item_list_msz);
        CHECK(PdhPlaSetItemListW(cname_w, NULL, it) == ERROR_SUCCESS);

        wr_u32(it, 0x00, PLA_TRACE_LOG);
        CHECK(PdhPlaAddItemW(cname_w, NULL, it) == PDH_PLA_ERROR_TYPE_MISMATCH_VAL);
        CHECK(PdhPlaSetItemListW(cname_w, NULL, it) == PDH_PLA_ERROR_TYPE_MISMATCH_VAL);

        CHECK(PdhPlaRemoveAllItemsW(cname_w, NULL) == ERROR_SUCCESS);
        CHECK(PdhPlaRemoveAllItemsA(cname_a, NULL) == ERROR_SUCCESS);
        CHECK(PdhPlaRemoveAllItemsW(L"NoSuchPlaCol75", NULL) == PDH_PLA_ERROR_NOSTART_VAL);

        // ScheduleW/A & GetScheduleW (unaligned inputs & outputs + negative checks).
        unsigned char sch_in_slab[PDH_TIME_INFO_SIZE + 2];
        memset(sch_in_slab, 0x55, sizeof(sch_in_slab));
        unsigned char *si = sch_in_slab + 1;
        memset(si, 0, PDH_TIME_INFO_SIZE);
        wr_i64(si, 0x00, 130000000000000000LL);
        wr_i64(si, 0x08, 140000000000000000LL);
        CHECK(PdhPlaScheduleW(cname_w, NULL, PLA_AUTO_MODE_AT, si) == ERROR_SUCCESS);

        unsigned char st_mode_slab[6], et_mode_slab[6], sch_out_slab[PDH_TIME_INFO_SIZE + 2];
        memset(st_mode_slab, 0x44, sizeof(st_mode_slab));
        memset(et_mode_slab, 0x44, sizeof(et_mode_slab));
        memset(sch_out_slab, 0x44, sizeof(sch_out_slab));
        CHECK(PdhPlaGetScheduleW(
            cname_w, NULL,
            (LPDWORD)(void *)(st_mode_slab + 1),
            (LPDWORD)(void *)(et_mode_slab + 1),
            sch_out_slab + 1
        ) == ERROR_SUCCESS);
        CHECK(st_mode_slab[0] == 0x44 && st_mode_slab[5] == 0x44);
        CHECK(et_mode_slab[0] == 0x44 && et_mode_slab[5] == 0x44);
        CHECK(sch_out_slab[0] == 0x44 && sch_out_slab[sizeof(sch_out_slab) - 1] == 0x44);
        CHECK(rd_u32(st_mode_slab + 1, 0) == PLA_AUTO_MODE_AT);
        CHECK(rd_u32(et_mode_slab + 1, 0) == PLA_AUTO_MODE_AT);
        CHECK(rd_i64(sch_out_slab + 1, 0x00) == 130000000000000000LL);
        CHECK(rd_i64(sch_out_slab + 1, 0x08) == 140000000000000000LL);

        // Negative schedules: start > stop, invalid dwFlags.
        wr_i64(si, 0x00, 140000000000000000LL);
        wr_i64(si, 0x08, 130000000000000000LL);
        CHECK(PdhPlaScheduleW(cname_w, NULL, PLA_AUTO_MODE_AT, si) == PDH_PLA_ERROR_SCHEDULE_ELAPSED_VAL);
        CHECK(PdhPlaScheduleW(cname_w, NULL, 99u, si) == PDH_INVALID_ARGUMENT_VAL);

        // AFTER schedule mode, then clear via ScheduleA NONE.
        memset(si, 0, PDH_TIME_INFO_SIZE);
        wr_i64(si, 0x08, 10LL);
        wr_u32(si, 0x10, 2u); // minutes
        CHECK(PdhPlaScheduleW(cname_w, NULL, PLA_AUTO_MODE_AFTER, si) == ERROR_SUCCESS);
        DWORD sm_after = 0, em_after = 0;
        unsigned char ti_after[PDH_TIME_INFO_SIZE];
        CHECK(PdhPlaGetScheduleW(cname_w, NULL, &sm_after, &em_after, ti_after) == ERROR_SUCCESS);
        CHECK(em_after == PLA_AUTO_MODE_AFTER);

        memset(si, 0, PDH_TIME_INFO_SIZE);
        CHECK(PdhPlaScheduleA(cname_a, NULL, PLA_AUTO_MODE_NONE, si) == ERROR_SUCCESS);
        CHECK(PdhPlaGetScheduleW(cname_w, NULL, &sm_after, &em_after, ti_after) == ERROR_SUCCESS);
        CHECK(sm_after == PLA_AUTO_MODE_NONE && em_after == PLA_AUTO_MODE_NONE);

        // RunAs: default identity succeeds; non-default credentials honestly rejected.
        CHECK(PdhiPlaSetRunAs(cname_w, NULL, L"<Default>", NULL) == ERROR_SUCCESS);
        CHECK(PdhPlaSetRunAsW(cname_w, NULL, L"<Default>", NULL) == ERROR_SUCCESS);
        CHECK(PdhPlaSetRunAsW(cname_w, NULL, L"CONTOSO\\NoSuchAccount", L"secret") == PDH_ACCESS_DENIED_VAL);

        // DeleteA succeeds; subsequent DeleteW fails with NOSTART.
        CHECK(PdhPlaDeleteA(cname_a, NULL) == ERROR_SUCCESS);
        CHECK(PdhPlaDeleteW(cname_w, NULL) == PDH_PLA_ERROR_NOSTART_VAL);
    }

    // Restore pre-existing registry values.
    restore_reg_value(RegSetValueExW, RegDeleteValueW, h_cv, L"CurrentVersion", &saved_ver);
    restore_reg_value(RegSetValueExW, RegDeleteValueW, h_cv, L"CurrentBuildNumber", &saved_bld);
    restore_reg_value(RegSetValueExW, RegDeleteValueW, h_qroot, L"Configuration", &saved_cfg);
    restore_reg_value(RegSetValueExW, RegDeleteValueW, h_sm, L"Replace Blanks", &saved_rb);
    RegCloseKey(h_qroot);
    RegCloseKey(h_sm);
    RegCloseKey(h_cv);

    puts("PASS zero_perf75");
    return 0;
}
