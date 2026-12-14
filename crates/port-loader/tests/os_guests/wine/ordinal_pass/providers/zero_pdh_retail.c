// Dynamic Win64 guest test for pdh.dll 009/locale translation, PdhAdd009CounterA/W,
// and PdhVbGetLogFileSize (ABI verified against Windows x64 pdh.dll 10.0).
#undef _WIN32_WINNT
#include "check.h"
#include <pdh.h>
#include <pdhmsg.h>
#include <stddef.h>

typedef PDH_STATUS (WINAPI *translate_w_fn)(LPCWSTR, LPWSTR, LPDWORD);
typedef PDH_STATUS (WINAPI *translate_a_fn)(LPCSTR, LPSTR, LPDWORD);
typedef PDH_STATUS (WINAPI *add009_w_fn)(PDH_HQUERY, LPCWSTR, DWORD_PTR, PDH_HCOUNTER *);
typedef PDH_STATUS (WINAPI *add009_a_fn)(PDH_HQUERY, LPCSTR, DWORD_PTR, PDH_HCOUNTER *);
typedef PDH_STATUS (WINAPI *vb_log_size_fn)(PDH_HLOG, LONG *);

typedef PDH_STATUS (WINAPI *open_query_w_fn)(LPCWSTR, DWORD_PTR, PDH_HQUERY *);
typedef PDH_STATUS (WINAPI *close_query_fn)(PDH_HQUERY);
typedef PDH_STATUS (WINAPI *collect_fn)(PDH_HQUERY);
typedef PDH_STATUS (WINAPI *get_fmt_fn)(PDH_HCOUNTER, DWORD, LPDWORD, PPDH_FMT_COUNTERVALUE);
typedef PDH_STATUS (WINAPI *open_log_w_fn)(LPCWSTR, DWORD, LPDWORD, PDH_HQUERY, DWORD, LPCWSTR, PDH_HLOG *);
typedef PDH_STATUS (WINAPI *update_log_w_fn)(PDH_HLOG, LPCWSTR);
typedef PDH_STATUS (WINAPI *get_log_size_fn)(PDH_HLOG, LONGLONG *);
typedef PDH_STATUS (WINAPI *close_log_fn)(PDH_HLOG, DWORD);
typedef PDH_STATUS (WINAPI *bind_ds_w_fn)(PDH_HLOG *, LPCWSTR);

typedef LONG (WINAPI *reg_create_w_fn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *reg_set_w_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *reg_delete_w_fn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *reg_close_fn)(HKEY);

static int write_perflib_multi_sz(
    reg_create_w_fn pCreate,
    reg_set_w_fn pSet,
    reg_close_fn pClose,
    const wchar_t *subkey,
    const wchar_t *multi_sz,
    DWORD wchar_count
) {
    HKEY hk = NULL;
    DWORD disp = 0;
    LONG rc = pCreate(
        HKEY_LOCAL_MACHINE,
        subkey,
        0,
        NULL,
        0,
        KEY_WRITE | KEY_READ,
        NULL,
        &hk,
        &disp
    );
    if (rc != ERROR_SUCCESS || hk == NULL) {
        return 0;
    }
    rc = pSet(hk, L"Counter", 0, REG_MULTI_SZ, (const BYTE *)multi_sz, wchar_count * (DWORD)sizeof(wchar_t));
    pClose(hk);
    return rc == ERROR_SUCCESS;
}

int main(void) {
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    HMODULE pdh = LoadLibraryA("pdh.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(k32 && pdh && adv);
    CHECK(is_port_builtin(k32) && is_port_builtin(pdh) && is_port_builtin(adv));

    translate_w_fn pTranslate009W = (translate_w_fn)(void *)GetProcAddress(pdh, "PdhTranslate009CounterW");
    translate_w_fn pTranslateLocaleW = (translate_w_fn)(void *)GetProcAddress(pdh, "PdhTranslateLocaleCounterW");
    translate_a_fn pTranslate009A = (translate_a_fn)(void *)GetProcAddress(pdh, "PdhTranslate009CounterA");
    translate_a_fn pTranslateLocaleA = (translate_a_fn)(void *)GetProcAddress(pdh, "PdhTranslateLocaleCounterA");
    add009_w_fn pAdd009W = (add009_w_fn)(void *)GetProcAddress(pdh, "PdhAdd009CounterW");
    add009_a_fn pAdd009A = (add009_a_fn)(void *)GetProcAddress(pdh, "PdhAdd009CounterA");
    vb_log_size_fn pVbLogSize = (vb_log_size_fn)(void *)GetProcAddress(pdh, "PdhVbGetLogFileSize");

    open_query_w_fn pOpenQueryW = (open_query_w_fn)(void *)GetProcAddress(pdh, "PdhOpenQueryW");
    close_query_fn pCloseQuery = (close_query_fn)(void *)GetProcAddress(pdh, "PdhCloseQuery");
    collect_fn pCollect = (collect_fn)(void *)GetProcAddress(pdh, "PdhCollectQueryData");
    get_fmt_fn pGetFmt = (get_fmt_fn)(void *)GetProcAddress(pdh, "PdhGetFormattedCounterValue");
    open_log_w_fn pOpenLogW = (open_log_w_fn)(void *)GetProcAddress(pdh, "PdhOpenLogW");
    update_log_w_fn pUpdateLogW = (update_log_w_fn)(void *)GetProcAddress(pdh, "PdhUpdateLogW");
    get_log_size_fn pGetLogSize = (get_log_size_fn)(void *)GetProcAddress(pdh, "PdhGetLogFileSize");
    close_log_fn pCloseLog = (close_log_fn)(void *)GetProcAddress(pdh, "PdhCloseLog");
    bind_ds_w_fn pBindDsW = (bind_ds_w_fn)(void *)GetProcAddress(pdh, "PdhBindInputDataSourceW");

    reg_create_w_fn pRegCreateW = (reg_create_w_fn)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    reg_set_w_fn pRegSetW = (reg_set_w_fn)(void *)GetProcAddress(adv, "RegSetValueExW");
    reg_delete_w_fn pRegDeleteW = (reg_delete_w_fn)(void *)GetProcAddress(adv, "RegDeleteKeyW");
    reg_close_fn pRegClose = (reg_close_fn)(void *)GetProcAddress(adv, "RegCloseKey");

    CHECK(pTranslate009W && pTranslateLocaleW && pTranslate009A && pTranslateLocaleA);
    CHECK(pAdd009W && pAdd009A && pVbLogSize);
    CHECK(pOpenQueryW && pCloseQuery && pCollect && pGetFmt);
    CHECK(pOpenLogW && pUpdateLogW && pGetLogSize && pCloseLog && pBindDsW);
    CHECK(pRegCreateW && pRegSetW && pRegDeleteW && pRegClose);

    /* 1. Wide translation: size probe, end-zeroing, unaligned output, wildcards, numeric IDs, errors. */
    {
        const wchar_t *src = L"\\processor(_Total#0)\\% processor time";
        const wchar_t *want = L"\\Processor(_Total)\\% Processor Time";
        DWORD cch = 0;
        CHECK((DWORD)pTranslate009W(src, NULL, &cch) == PDH_MORE_DATA);
        CHECK(cch == (DWORD)wcslen(want) + 1u);

        DWORD bad_cch = cch;
        CHECK((DWORD)pTranslate009W(src, NULL, &bad_cch) == PDH_INVALID_ARGUMENT);
        CHECK(bad_cch == cch);

        wchar_t short_buf[8];
        for (int i = 0; i < 8; ++i) short_buf[i] = 0xBEEFu;
        DWORD short_cch = 6;
        CHECK((DWORD)pTranslateLocaleW(src, short_buf, &short_cch) == PDH_MORE_DATA);
        CHECK(short_cch == cch);
        CHECK(short_buf[0] == 0 && short_buf[5] == 0 && short_buf[6] == 0xBEEFu);

        unsigned char slab_w[256];
        memset(slab_w, 0xCC, sizeof(slab_w));
        DWORD out_cch = cch;
        wchar_t *dst_w = (wchar_t *)(void *)(slab_w + 1);
        CHECK((DWORD)pTranslate009W(src, dst_w, &out_cch) == ERROR_SUCCESS);
        CHECK(out_cch == cch);
        wchar_t aligned_w[128];
        memcpy(aligned_w, dst_w, cch * sizeof(wchar_t));
        CHECK(wcscmp(aligned_w, want) == 0);
        CHECK(slab_w[0] == 0xCC && slab_w[1 + cch * sizeof(wchar_t)] == 0xCC);

        const wchar_t *cases[][2] = {
            { L"\\\\.\\process(parent/app#2)\\working set", L"\\\\.\\Process(parent/app#2)\\Working Set" },
            { L"\\Processor(_Total)\\*", L"\\Processor(_Total)\\*" },
            { L"\\*(*)\\*", L"\\*(*)\\*" },
            { L"\\*\\working set", L"\\*\\Working Set" },
            { L"\\238(_Total)\\6", L"\\238(_Total)\\6" },
            { L"\\processor(_Total)\\% processor utility", L"\\Processor(_Total)\\% Processor Utility" },
        };
        for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); ++i) {
            wchar_t out[128];
            DWORD n = 128;
            CHECK((DWORD)pTranslateLocaleW(cases[i][0], out, &n) == ERROR_SUCCESS);
            CHECK(wcscmp(out, cases[i][1]) == 0);
            CHECK(n == (DWORD)wcslen(cases[i][1]) + 1u);
        }

        /* Invalid arguments zero ends when capacity > 0. */
        wchar_t err_buf[4] = { 0xAAAAu, 0xAAAAu, 0xAAAAu, 0xAAAAu };
        DWORD err_n = 4;
        CHECK((DWORD)pTranslate009W(NULL, err_buf, &err_n) == PDH_INVALID_ARGUMENT);
        CHECK(err_buf[0] == 0 && err_buf[3] == 0);
        CHECK((DWORD)pTranslate009W(src, NULL, NULL) == PDH_INVALID_ARGUMENT);
        err_n = 0;
        CHECK((DWORD)pTranslate009W(L"", NULL, &err_n) == PDH_INVALID_ARGUMENT);

        wchar_t overlong[2064];
        wcscpy(overlong, L"\\Memory\\");
        for (size_t i = 8; i < 2058; ++i) overlong[i] = L'a';
        overlong[2058] = L'\0';
        err_n = 0;
        CHECK((DWORD)pTranslate009W(overlong, NULL, &err_n) == PDH_INVALID_ARGUMENT);

        /* Status codes for bad path, remote machine, unknown object/counter, zero IDs. */
        DWORD probe = 0;
        CHECK((DWORD)pTranslate009W(L"not-a-path", NULL, &probe) == PDH_CSTATUS_BAD_COUNTERNAME);
        CHECK((DWORD)pTranslate009W(L"\\\\remote-invalid-host\\Memory\\Available Bytes", NULL, &probe) == PDH_CSTATUS_NO_MACHINE);
        CHECK((DWORD)pTranslate009W(L"\\NoSuchObject\\Available Bytes", NULL, &probe) == PDH_CSTATUS_NO_OBJECT);
        CHECK((DWORD)pTranslate009W(L"\\Memory\\% Processor Time", NULL, &probe) == PDH_CSTATUS_NO_COUNTER);
        CHECK((DWORD)pTranslate009W(L"\\0(_Total)\\6", NULL, &probe) == PDH_CSTATUS_NO_OBJECT);
        CHECK((DWORD)pTranslate009W(L"\\Processor(_Total)\\0", NULL, &probe) == PDH_CSTATUS_NO_COUNTER);
        CHECK((DWORD)pTranslate009W(L"\\*\\NoSuchCounter", NULL, &probe) == PDH_CSTATUS_NO_COUNTER);
    }

    /* 2. ANSI translation: size probe, end-zeroing, unaligned output, negative guards. */
    {
        const char *src_a = "\\memory\\available mbytes";
        const char *want_a = "\\Memory\\Available MBytes";
        DWORD acch = 0;
        CHECK((DWORD)pTranslate009A(src_a, NULL, &acch) == PDH_MORE_DATA);
        CHECK(acch == (DWORD)strlen(want_a) + 1u);

        char short_a[8];
        memset(short_a, 0xAA, sizeof(short_a));
        DWORD short_n = 5;
        CHECK((DWORD)pTranslateLocaleA(src_a, short_a, &short_n) == PDH_MORE_DATA);
        CHECK(short_n == acch && short_a[0] == 0 && short_a[4] == 0 && (unsigned char)short_a[5] == 0xAA);

        unsigned char slab_a[128];
        memset(slab_a, 0xDD, sizeof(slab_a));
        char *dst_a = (char *)(void *)(slab_a + 1);
        DWORD out_a = acch;
        CHECK((DWORD)pTranslateLocaleA(src_a, dst_a, &out_a) == ERROR_SUCCESS);
        CHECK(out_a == acch && strcmp(dst_a, want_a) == 0);
        CHECK(slab_a[0] == 0xDD && slab_a[1 + acch] == 0xDD);

        char probe_a[4] = { 0x55, 0x55, 0x55, 0x55 };
        DWORD probe_n = 4;
        CHECK((DWORD)pTranslate009A(NULL, probe_a, &probe_n) == PDH_INVALID_ARGUMENT);
        CHECK(probe_a[0] == 0 && probe_a[3] == 0);
        CHECK((DWORD)pTranslate009A(src_a, NULL, NULL) == PDH_INVALID_ARGUMENT);
    }

    /* 3. Guest Perflib registry localization (only existing guest counters; fake entries rejected). */
    {
        static const wchar_t kPerflib009[] =
            L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Perflib\\009";
        static const wchar_t kPerflibCur[] =
            L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Perflib\\CurrentLanguage";
        static const wchar_t kEnTable[] =
            L"238\0Processor\0"
            L"6\0% Processor Time\0"
            L"9990\0FakeObject\0"
            L"9992\0FakeCounter\0";
        static const wchar_t kLocTable[] =
            L"238\0Prozessor\0"
            L"6\0Prozessorzeit (%)\0"
            L"9990\0GefaelschesObjekt\0"
            L"9992\0GefaelschesZaehler\0";

        CHECK(write_perflib_multi_sz(pRegCreateW, pRegSetW, pRegClose, kPerflib009, kEnTable,
                                     (DWORD)(sizeof(kEnTable) / sizeof(kEnTable[0]))));
        CHECK(write_perflib_multi_sz(pRegCreateW, pRegSetW, pRegClose, kPerflibCur, kLocTable,
                                     (DWORD)(sizeof(kLocTable) / sizeof(kLocTable[0]))));

        wchar_t loc_w[128] = {0};
        DWORD loc_n = 128;
        CHECK((DWORD)pTranslateLocaleW(L"\\processor(_Total)\\% processor time", loc_w, &loc_n) == ERROR_SUCCESS);
        CHECK(wcscmp(loc_w, L"\\Prozessor(_Total)\\Prozessorzeit (%)") == 0);

        wchar_t back_w[128] = {0};
        DWORD back_n = 128;
        CHECK((DWORD)pTranslate009W(loc_w, back_w, &back_n) == ERROR_SUCCESS);
        CHECK(wcscmp(back_w, L"\\Processor(_Total)\\% Processor Time") == 0);

        char loc_a[128] = {0};
        DWORD loc_an = 128;
        CHECK((DWORD)pTranslateLocaleA("\\processor(_Total)\\% processor time", loc_a, &loc_an) == ERROR_SUCCESS);
        CHECK(strcmp(loc_a, "\\Prozessor(_Total)\\Prozessorzeit (%)") == 0);

        char back_a[128] = {0};
        DWORD back_an = 128;
        CHECK((DWORD)pTranslate009A(loc_a, back_a, &back_an) == ERROR_SUCCESS);
        CHECK(strcmp(back_a, "\\Processor(_Total)\\% Processor Time") == 0);

        /* Non-existent counters in Perflib must NOT be fabricated. */
        DWORD fake_n = 0;
        CHECK((DWORD)pTranslateLocaleW(L"\\FakeObject\\FakeCounter", NULL, &fake_n) == PDH_CSTATUS_NO_OBJECT);
        CHECK((DWORD)pTranslate009W(L"\\GefaelschesObjekt\\GefaelschesZaehler", NULL, &fake_n) == PDH_CSTATUS_NO_OBJECT);

        pRegDeleteW(HKEY_LOCAL_MACHINE, kPerflibCur);
        pRegDeleteW(HKEY_LOCAL_MACHINE, kPerflib009);
    }

    /* 4. PdhAdd009CounterW/A real query lifecycle + error handling. */
    PDH_HQUERY query = NULL;
    CHECK((DWORD)pOpenQueryW(NULL, 0, &query) == ERROR_SUCCESS && query != NULL);
    {
        unsigned char c_slab[sizeof(PDH_HCOUNTER) + 2];
        memset(c_slab, 0xBB, sizeof(c_slab));
        PDH_HCOUNTER *unaligned_c = (PDH_HCOUNTER *)(void *)(c_slab + 1);
        CHECK((DWORD)pAdd009W(query, L"\\memory\\available bytes", 11, unaligned_c) == ERROR_SUCCESS);
        PDH_HCOUNTER c_mem = NULL;
        memcpy(&c_mem, unaligned_c, sizeof(c_mem));
        CHECK(c_mem != NULL && c_slab[0] == 0xBB && c_slab[sizeof(c_slab) - 1] == 0xBB);

        PDH_HCOUNTER c_up = NULL;
        CHECK((DWORD)pAdd009A(query, "\\system\\system up time", 22, &c_up) == ERROR_SUCCESS && c_up != NULL);

        PDH_HCOUNTER bad_c = (PDH_HCOUNTER)(uintptr_t)0xCAFEu;
        CHECK((DWORD)pAdd009W(query, L"\\NoObj\\NoCtr", 0, &bad_c) == PDH_CSTATUS_NO_OBJECT);
        CHECK(bad_c == NULL);
        bad_c = (PDH_HCOUNTER)(uintptr_t)0xCAFEu;
        CHECK((DWORD)pAdd009W(NULL, L"\\memory\\available bytes", 0, &bad_c) == PDH_INVALID_HANDLE);
        CHECK(bad_c == NULL);
        CHECK((DWORD)pAdd009A(query, "\\memory\\available bytes", 0, NULL) == PDH_INVALID_ARGUMENT);
        bad_c = (PDH_HCOUNTER)(uintptr_t)0xCAFEu;
        CHECK((DWORD)pAdd009A(query, "", 0, &bad_c) == PDH_INVALID_ARGUMENT);
        CHECK(bad_c == NULL);

        CHECK((DWORD)pCollect(query) == ERROR_SUCCESS);
        PDH_FMT_COUNTERVALUE fv;
        memset(&fv, 0, sizeof(fv));
        CHECK((DWORD)pGetFmt(c_mem, PDH_FMT_LARGE, NULL, &fv) == ERROR_SUCCESS);
        CHECK(fv.CStatus == PDH_CSTATUS_VALID_DATA && fv.largeValue > 0);
        memset(&fv, 0, sizeof(fv));
        CHECK((DWORD)pGetFmt(c_up, PDH_FMT_DOUBLE, NULL, &fv) == ERROR_SUCCESS);
        CHECK(fv.CStatus == PDH_CSTATUS_VALID_DATA && fv.doubleValue >= 0.0);
    }

    /* 5. PdhVbGetLogFileSize against writable + bound read-only CSV logs + error guards. */
    {
        wchar_t tmp_dir[MAX_PATH];
        DWORD tlen = GetTempPathW(MAX_PATH, tmp_dir);
        CHECK(tlen > 0 && tlen + 24 < MAX_PATH);
        wchar_t log_path[MAX_PATH];
        wcscpy(log_path, tmp_dir);
        wcscat(log_path, L"pdh_retail_vb.csv");
        DeleteFileW(log_path);

        DWORD log_type = PDH_LOG_TYPE_UNDEFINED;
        PDH_HLOG wlog = NULL;
        CHECK((DWORD)pOpenLogW(log_path, PDH_LOG_WRITE_ACCESS | PDH_LOG_CREATE_ALWAYS,
                               &log_type, query, 0, NULL, &wlog) == ERROR_SUCCESS);
        CHECK(wlog != NULL);
        CHECK((DWORD)pUpdateLogW(wlog, NULL) == ERROR_SUCCESS);

        LONGLONG ll1 = 0;
        CHECK((DWORD)pGetLogSize(wlog, &ll1) == ERROR_SUCCESS && ll1 > 0);
        unsigned char vb_slab[sizeof(LONG) + 2];
        memset(vb_slab, 0xEE, sizeof(vb_slab));
        LONG *unaligned_sz = (LONG *)(void *)(vb_slab + 1);
        CHECK((DWORD)pVbLogSize(wlog, unaligned_sz) == ERROR_SUCCESS);
        LONG vb1 = 0;
        memcpy(&vb1, unaligned_sz, sizeof(vb1));
        CHECK((LONGLONG)vb1 == ll1 && vb_slab[0] == 0xEE && vb_slab[sizeof(vb_slab) - 1] == 0xEE);

        CHECK((DWORD)pUpdateLogW(wlog, NULL) == ERROR_SUCCESS);
        LONGLONG ll2 = 0;
        LONG vb2 = 0;
        CHECK((DWORD)pGetLogSize(wlog, &ll2) == ERROR_SUCCESS);
        CHECK((DWORD)pVbLogSize(wlog, &vb2) == ERROR_SUCCESS);
        CHECK((LONGLONG)vb2 == ll2 && vb2 > vb1);
        CHECK((DWORD)pCloseLog(wlog, 0) == ERROR_SUCCESS);

        /* Bound read-only data source returns the same byte size. */
        wchar_t multi_path[MAX_PATH + 2];
        memset(multi_path, 0, sizeof(multi_path));
        wcscpy(multi_path, log_path);
        PDH_HLOG rlog = NULL;
        CHECK((DWORD)pBindDsW(&rlog, multi_path) == ERROR_SUCCESS && rlog != NULL);
        LONG vb_ro = -1;
        CHECK((DWORD)pVbLogSize(rlog, &vb_ro) == ERROR_SUCCESS && vb_ro == vb2);
        CHECK((DWORD)pCloseLog(rlog, 0) == ERROR_SUCCESS);
        DeleteFileW(log_path);

        /* Negative guards: NULL lSize, live handle, invalid handle (and *lSize zeroing). */
        CHECK((DWORD)pVbLogSize(NULL, NULL) == PDH_INVALID_ARGUMENT);
        LONG sentinel = 0x12345678L;
        CHECK((DWORD)pVbLogSize(NULL, &sentinel) == PDH_INVALID_DATASOURCE);
        CHECK(sentinel == 0);
        sentinel = 0x12345678L;
        CHECK((DWORD)pVbLogSize((PDH_HLOG)(uintptr_t)0x5A00FFFFu, &sentinel) == PDH_INVALID_HANDLE);
        CHECK(sentinel == 0);
    }

    CHECK((DWORD)pCloseQuery(query) == ERROR_SUCCESS);
    CHECK(FreeLibrary(adv) && FreeLibrary(pdh));

    puts("PASS zero_pdh_retail");
    return 0;
}
