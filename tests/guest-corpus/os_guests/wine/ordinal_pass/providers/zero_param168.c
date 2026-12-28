// Dynamic Win64 guest test for verified Windows 7 / Windows 8 guest-local
// wer.dll secondary parameter and state-text exports:
//   WerpAddSecondaryParameter, WerpGetNumSecParams,
//   WerpGetSecParamByIndex, WerpAddTextToReport.
// Strictly guest-local: exercises live HREPORT handles, Report.wer loading via
// WerpLoadReport, state-text consumption via WerpGetTextFromReport, unaligned
// guest pointers, and VirtualAlloc guard/read-only memory boundaries.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name != NULL)

#define PAGE_STRIDE 0x4000u

#define HR_OK                       ((HRESULT)0x00000000L)
#define HR_FAIL                     ((HRESULT)0x80004005L)
#define HR_INVALIDARG               ((HRESULT)0x80070057L)
#define HR_OUTOFMEMORY              ((HRESULT)0x8007000EL)
#define HR_NOT_FOUND                ((HRESULT)0x80070490L)
#define HR_PARAMETER_QUOTA_EXCEEDED ((HRESULT)0x80070503L)
#define HR_DISP_E_BADINDEX          ((HRESULT)0x8002000BL)

#define WER_REP_APP_CRASH 2u
#define MAX_STATE_ENTRIES 1024u

typedef HRESULT (WINAPI *fn_WerReportCreate)(LPCWSTR, DWORD, const void *, HANDLE *);
typedef HRESULT (WINAPI *fn_WerReportSetParameter)(HANDLE, DWORD, LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *fn_WerReportCloseHandle)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpLoadReport)(HANDLE, LPCWSTR, HANDLE *, DWORD, BOOL);
typedef HRESULT (WINAPI *fn_WerpGetTextFromReport)(HANDLE, LPCWSTR, LPCWSTR *);

typedef HRESULT (WINAPI *fn_WerpAddSecondaryParameter)(HANDLE, LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *fn_WerpGetNumSecParams)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetSecParamByIndex)(HANDLE, DWORD, LPCWSTR *, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpAddTextToReport)(HANDLE, LPCWSTR, LPCWSTR);

static LPCWSTR write_unaligned_w(uint8_t *buf, size_t off, const WCHAR *s) {
    size_t len = wcslen(s) + 1;
    memcpy(buf + off, s, len * sizeof(WCHAR));
    return (LPCWSTR)(const void *)(buf + off);
}

static int write_utf16le_bom_ascii(LPCWSTR path, const char *ascii) {
    HANDLE fh = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                            FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    size_t n = strlen(ascii);
    uint16_t bom = 0xFEFFu;
    DWORD written = 0;
    BOOL ok = WriteFile(fh, &bom, 2, &written, NULL) && written == 2;
    for (size_t i = 0; ok && i < n; i++) {
        uint16_t u = (uint16_t)(unsigned char)ascii[i];
        ok = WriteFile(fh, &u, 2, &written, NULL) && written == 2;
    }
    if (!CloseHandle(fh)) ok = FALSE;
    return ok ? 1 : 0;
}

int main(void) {
    HMODULE wer = LoadLibraryA("wer.dll");
    CHECK(wer != NULL);

    BIND(wer, WerReportCreate,           fn_WerReportCreate);
    BIND(wer, WerReportSetParameter,     fn_WerReportSetParameter);
    BIND(wer, WerReportCloseHandle,      fn_WerReportCloseHandle);
    BIND(wer, WerpLoadReport,            fn_WerpLoadReport);
    BIND(wer, WerpGetTextFromReport,     fn_WerpGetTextFromReport);

    BIND(wer, WerpAddSecondaryParameter, fn_WerpAddSecondaryParameter);
    BIND(wer, WerpGetNumSecParams,       fn_WerpGetNumSecParams);
    BIND(wer, WerpGetSecParamByIndex,    fn_WerpGetSecParamByIndex);
    BIND(wer, WerpAddTextToReport,       fn_WerpAddTextToReport);

    // -------------------------------------------------------------------------
    // 1. Live report secondary parameters: count, sanitization, bounds,
    //    case-insensitive update, pointer stability, and 0x6B8 quota
    // -------------------------------------------------------------------------
    HANDLE h = NULL;
    CHECK(p_WerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, NULL, &h) == HR_OK);
    CHECK(h != NULL);

    DWORD count = 0xDEADBEEFu;
    CHECK(p_WerpGetNumSecParams(h, &count) == HR_OK);
    CHECK(count == 0);

    LPCWSTR sentinel = (LPCWSTR)(uintptr_t)0x1234u;
    LPCWSTR out_k = sentinel;
    LPCWSTR out_v = sentinel;
    CHECK(p_WerpGetSecParamByIndex(h, 0, &out_k, &out_v) == HR_DISP_E_BADINDEX);
    CHECK(out_k == sentinel && out_v == sentinel);

    // Exact max lengths (16 / 32) with '&' -> '_' replacement.
    CHECK(p_WerpAddSecondaryParameter(
              h, L"0123456789&BCDEF", L"val&01234567890123456789012345&Z") == HR_OK);
    // Exceeding 16 or 32 fails with E_INVALIDARG.
    CHECK(p_WerpAddSecondaryParameter(h, L"0123456789ABCDEFG", L"ok") == HR_INVALIDARG);
    CHECK(p_WerpAddSecondaryParameter(
              h, L"ok", L"012345678901234567890123456789012") == HR_INVALIDARG);

    // Empty name & value succeed.
    CHECK(p_WerpAddSecondaryParameter(h, L"", L"") == HR_OK);
    CHECK(p_WerpAddSecondaryParameter(h, L"AlphaKey", L"One&1") == HR_OK);

    CHECK(p_WerpGetNumSecParams(h, &count) == HR_OK && count == 3);

    LPCWSTR k0 = NULL, v0 = NULL;
    CHECK(p_WerpGetSecParamByIndex(h, 0, &k0, &v0) == HR_OK);
    CHECK(wcscmp(k0, L"0123456789_BCDEF") == 0);
    CHECK(wcscmp(v0, L"val_01234567890123456789012345_Z") == 0);

    LPCWSTR k1 = NULL, v1 = NULL;
    CHECK(p_WerpGetSecParamByIndex(h, 1, &k1, &v1) == HR_OK);
    CHECK(wcscmp(k1, L"") == 0 && wcscmp(v1, L"") == 0);

    // Case-insensitive update keeps index, count, and original key casing;
    // earlier pointers remain valid.
    CHECK(p_WerpAddSecondaryParameter(h, L"alphakey", L"Two&2") == HR_OK);
    CHECK(p_WerpGetNumSecParams(h, &count) == HR_OK && count == 3);
    LPCWSTR k2 = NULL, v2 = NULL;
    CHECK(p_WerpGetSecParamByIndex(h, 2, &k2, &v2) == HR_OK);
    CHECK(wcscmp(k2, L"AlphaKey") == 0);
    CHECK(wcscmp(v2, L"Two_2") == 0);
    CHECK(wcscmp(k0, L"0123456789_BCDEF") == 0);
    CHECK(wcscmp(v0, L"val_01234567890123456789012345_Z") == 0);
    CHECK(p_WerpGetSecParamByIndex(h, 3, &out_k, &out_v) == HR_DISP_E_BADINDEX);

    // Total budget 0x6B8 (1720) across Sig[0..9] + Sec params.
    {
        HANDLE hq = NULL;
        CHECK(p_WerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, NULL, &hq) == HR_OK);
        WCHAR big[171];
        for (size_t i = 0; i < 170; i++) big[i] = L'S';
        big[170] = L'\0';
        for (DWORD i = 0; i < 10; i++) {
            WCHAR pname[16];
            swprintf(pname, 16, L"P%lu", (unsigned long)i);
            CHECK(p_WerReportSetParameter(hq, i, pname, big) == HR_OK);
        }
        // 1 + 10*(170 + 1) + 1 + 8 == 1720 == 0x6B8 -> S_OK.
        CHECK(p_WerpAddSecondaryParameter(hq, L"Fits", L"1234") == HR_OK);
        // Next entry pushes past 0x6B8 -> ERROR_PARAMETER_QUOTA_EXCEEDED.
        CHECK(p_WerpAddSecondaryParameter(hq, L"O", L"V") == HR_PARAMETER_QUOTA_EXCEEDED);
        CHECK(p_WerReportCloseHandle(hq) == HR_OK);
    }

    // -------------------------------------------------------------------------
    // 2. WerpAddTextToReport + WerpGetTextFromReport round-trip, NULL clear,
    //    error code distinction, and bounded 1024-entry cap
    // -------------------------------------------------------------------------
    CHECK(p_WerpAddTextToReport(NULL, L"Key", L"Val") == HR_INVALIDARG);
    CHECK(p_WerpAddTextToReport((HANDLE)(uintptr_t)0x57459999u, NULL, NULL) == HR_INVALIDARG);
    CHECK(p_WerpAddTextToReport(h, NULL, L"Val") == HR_FAIL);

    CHECK(p_WerpAddTextToReport(h, L"BuildBranch", L"win8_rtm") == HR_OK);
    LPCWSTR tv = NULL;
    CHECK(p_WerpGetTextFromReport(h, L"buildbranch", &tv) == HR_OK);
    CHECK(wcscmp(tv, L"win8_rtm") == 0);

    CHECK(p_WerpAddTextToReport(h, L"buildbranch", L"win7_sp1") == HR_OK);
    CHECK(p_WerpGetTextFromReport(h, L"BuildBranch", &tv) == HR_OK);
    CHECK(wcscmp(tv, L"win7_sp1") == 0);

    // NULL value succeeds and clears the value for WerpGetTextFromReport.
    CHECK(p_WerpAddTextToReport(h, L"BuildBranch", NULL) == HR_OK);
    CHECK(p_WerpGetTextFromReport(h, L"BuildBranch", &tv) == HR_NOT_FOUND);

    // Bounded cap of 1024 state entries: overflow -> E_OUTOFMEMORY, overwrite -> S_OK.
    {
        HANDLE hc = NULL;
        CHECK(p_WerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, NULL, &hc) == HR_OK);
        for (DWORD i = 0; i < MAX_STATE_ENTRIES; i++) {
            WCHAR kbuf[32];
            swprintf(kbuf, 32, L"StateKey_%lu", (unsigned long)i);
            CHECK(p_WerpAddTextToReport(hc, kbuf, L"v") == HR_OK);
        }
        CHECK(p_WerpAddTextToReport(hc, L"StateKey_Overflow", L"v") == HR_OUTOFMEMORY);
        CHECK(p_WerpAddTextToReport(hc, L"statekey_0", L"updated") == HR_OK);
        CHECK(p_WerpGetTextFromReport(hc, L"StateKey_0", &tv) == HR_OK);
        CHECK(wcscmp(tv, L"updated") == 0);
        CHECK(p_WerReportCloseHandle(hc) == HR_OK);
    }

    // -------------------------------------------------------------------------
    // 3. Report store consumer: Report.wer Sec[i] and State[i] via WerpLoadReport
    // -------------------------------------------------------------------------
    {
        WCHAR tmp_dir[MAX_PATH];
        DWORD tlen = GetTempPathW(MAX_PATH, tmp_dir);
        CHECK(tlen > 0 && tlen < MAX_PATH - 48);
        WCHAR wer_file[MAX_PATH];
        swprintf(wer_file, MAX_PATH, L"%lszero_param168_%lu.wer",
                 tmp_dir, (unsigned long)GetCurrentProcessId());
        const char *report_text =
            "Version=1\r\n"
            "EventType=APPCRASH\r\n"
            "ReportType=2\r\n"
            "Sec[0].Key=StoreSec0\r\n"
            "Sec[0].Value=StoreVal0\r\n"
            "Sec[1].Key=StoreSec1\r\n"
            "Sec[1].Value=StoreVal1\r\n"
            "State[0].Key=StoreState\r\n"
            "State[0].Value=FromDisk\r\n";
        CHECK(write_utf16le_bom_ascii(wer_file, report_text));

        HANDLE hl = NULL;
        HRESULT hr = p_WerpLoadReport(NULL, wer_file, &hl, 0, FALSE);
        (void)DeleteFileW(wer_file);
        CHECK(hr == HR_OK && hl != NULL);

        DWORD sc = 0;
        CHECK(p_WerpGetNumSecParams(hl, &sc) == HR_OK && sc == 2);
        LPCWSTR sk = NULL, sv = NULL;
        CHECK(p_WerpGetSecParamByIndex(hl, 0, &sk, &sv) == HR_OK);
        CHECK(wcscmp(sk, L"StoreSec0") == 0 && wcscmp(sv, L"StoreVal0") == 0);
        CHECK(p_WerpGetSecParamByIndex(hl, 1, &sk, &sv) == HR_OK);
        CHECK(wcscmp(sk, L"StoreSec1") == 0 && wcscmp(sv, L"StoreVal1") == 0);

        LPCWSTR stv = NULL;
        CHECK(p_WerpGetTextFromReport(hl, L"storestate", &stv) == HR_OK);
        CHECK(wcscmp(stv, L"FromDisk") == 0);

        // Mutate loaded report via WerpAddSecondaryParameter and WerpAddTextToReport.
        CHECK(p_WerpAddSecondaryParameter(hl, L"storesec0", L"Patched&0") == HR_OK);
        CHECK(p_WerpGetSecParamByIndex(hl, 0, &sk, &sv) == HR_OK);
        CHECK(wcscmp(sk, L"StoreSec0") == 0 && wcscmp(sv, L"Patched_0") == 0);

        CHECK(p_WerpAddTextToReport(hl, L"STORESTATE", L"PatchedState") == HR_OK);
        CHECK(p_WerpGetTextFromReport(hl, L"StoreState", &stv) == HR_OK);
        CHECK(wcscmp(stv, L"PatchedState") == 0);

        CHECK(p_WerReportCloseHandle(hl) == HR_OK);
    }

    // -------------------------------------------------------------------------
    // 4. Unaligned (+1 byte) inputs and outputs across all four exports
    // -------------------------------------------------------------------------
    {
        uint8_t in_buf[256];
        memset(in_buf, 0, sizeof(in_buf));
        LPCWSTR u_name = write_unaligned_w(in_buf, 1,   L"Odd&Key");
        LPCWSTR u_val  = write_unaligned_w(in_buf, 65,  L"Odd&Val");
        LPCWSTR u_tk   = write_unaligned_w(in_buf, 129, L"OddText");
        LPCWSTR u_tv   = write_unaligned_w(in_buf, 193, L"OddTextVal");

        CHECK(p_WerpAddSecondaryParameter(h, u_name, u_val) == HR_OK);
        CHECK(p_WerpAddTextToReport(h, u_tk, u_tv) == HR_OK);

        uint8_t out_buf[64];
        memset(out_buf, 0xCC, sizeof(out_buf));
        DWORD *u_cnt = (DWORD *)(void *)(out_buf + 1);
        LPCWSTR *u_ok = (LPCWSTR *)(void *)(out_buf + 9);
        LPCWSTR *u_ov = (LPCWSTR *)(void *)(out_buf + 25);
        LPCWSTR *u_ot = (LPCWSTR *)(void *)(out_buf + 41);

        CHECK(p_WerpGetNumSecParams(h, u_cnt) == HR_OK);
        DWORD got_cnt = 0;
        memcpy(&got_cnt, u_cnt, sizeof(got_cnt));
        CHECK(got_cnt == 4);

        CHECK(p_WerpGetSecParamByIndex(h, 3, u_ok, u_ov) == HR_OK);
        LPCWSTR got_k = NULL, got_v = NULL;
        memcpy(&got_k, u_ok, sizeof(got_k));
        memcpy(&got_v, u_ov, sizeof(got_v));
        CHECK(wcscmp(got_k, L"Odd_Key") == 0);
        CHECK(wcscmp(got_v, L"Odd_Val") == 0);

        CHECK(p_WerpGetTextFromReport(h, u_tk, u_ot) == HR_OK);
        LPCWSTR got_t = NULL;
        memcpy(&got_t, u_ot, sizeof(got_t));
        CHECK(wcscmp(got_t, L"OddTextVal") == 0);
    }

    // -------------------------------------------------------------------------
    // 5. Negative NULL, read-only output, guard-page input, and closed handle
    // -------------------------------------------------------------------------
    CHECK(p_WerpGetNumSecParams(NULL, &count) == HR_FAIL);
    CHECK(p_WerpGetNumSecParams(h, NULL) == HR_FAIL);
    CHECK(p_WerpGetSecParamByIndex(NULL, 0, &out_k, &out_v) == HR_INVALIDARG);
    CHECK(p_WerpGetSecParamByIndex(h, 0, NULL, &out_v) == HR_INVALIDARG);
    CHECK(p_WerpGetSecParamByIndex(h, 0, &out_k, NULL) == HR_INVALIDARG);
    CHECK(p_WerpAddSecondaryParameter(NULL, L"K", L"V") == HR_INVALIDARG);
    CHECK(p_WerpAddSecondaryParameter(h, NULL, L"V") == HR_INVALIDARG);
    CHECK(p_WerpAddSecondaryParameter(h, L"K", NULL) == HR_INVALIDARG);

    {
        uint8_t *region = (uint8_t *)VirtualAlloc(
            NULL, PAGE_STRIDE * 3, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(region != NULL);
        uint8_t *ro_page = region;
        uint8_t *rw_page = region + PAGE_STRIDE;
        uint8_t *guard   = region + PAGE_STRIDE * 2;
        DWORD old_prot = 0;
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

        CHECK(p_WerpGetNumSecParams(h, (DWORD *)(void *)ro_page) == HR_FAIL);
        CHECK(p_WerpGetSecParamByIndex(
                  h, 0, (LPCWSTR *)(void *)ro_page, &out_v) == HR_INVALIDARG);
        CHECK(p_WerpGetSecParamByIndex(
                  h, 0, &out_k, (LPCWSTR *)(void *)ro_page) == HR_INVALIDARG);

        WCHAR *unterm = (WCHAR *)(void *)(guard - 4);
        unterm[0] = L'A';
        unterm[1] = L'B';
        CHECK(p_WerpAddSecondaryParameter(h, unterm, L"V") == HR_INVALIDARG);
        CHECK(p_WerpAddSecondaryParameter(h, L"K", unterm) == HR_INVALIDARG);
        CHECK(p_WerpAddTextToReport(h, unterm, L"V") == HR_FAIL);
        CHECK(p_WerpAddTextToReport(h, L"K", unterm) == HR_FAIL);

        rw_page[0] = 0x11;
        CHECK(VirtualFree(region, 0, MEM_RELEASE));
    }

    CHECK(p_WerReportCloseHandle(h) == HR_OK);
    CHECK(p_WerpGetNumSecParams(h, &count) == HR_FAIL);
    CHECK(p_WerpGetSecParamByIndex(h, 0, &out_k, &out_v) == HR_INVALIDARG);
    CHECK(p_WerpAddSecondaryParameter(h, L"K", L"V") == HR_INVALIDARG);
    CHECK(p_WerpAddTextToReport(h, L"K", L"V") == HR_INVALIDARG);

    CHECK(FreeLibrary(wer));
    puts("PASS zero_param168");
    return 0;
}
