// Dynamic Win64 guest test for verified guest-local wer.dll report store,
// Report.wer loading, store metadata, state text exports:
//   WerpOpenMachineArchive, WerpOpenMachineQueue, WerpCloseStore,
//   WerpEnumerateStoreStart, WerpEnumerateStoreNext,
//   WerpLoadReport, WerpGetStoreLocation, WerpGetStoreType, WerpDeleteReport,
//   WerpGetTextFromReport.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>
#include <wchar.h>

typedef struct {
    DWORD dwSize;
    HANDLE hProcess;
    WCHAR wzConsentKey[64];
    WCHAR wzFriendlyEventName[128];
    WCHAR wzApplicationName[128];
    WCHAR wzApplicationPath[260];
    WCHAR wzDescription[512];
    HWND hwndParent;
} WER_REPORT_INFO_LOCAL;

typedef HRESULT (WINAPI *fn_WerReportCloseHandle)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpGetEventType)(HANDLE, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpGetReportType)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetReportFlags)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetReportInformation)(HANDLE, WER_REPORT_INFO_LOCAL **);
typedef HRESULT (WINAPI *fn_WerpGetReportTime)(HANDLE, FILETIME *);
typedef HRESULT (WINAPI *fn_WerpGetNumSigParams)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetSigParamByIndex)(HANDLE, DWORD, LPCWSTR *, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpGetUIParamByIndex)(HANDLE, DWORD, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpGetDynamicParameter)(HANDLE, DWORD, LPCWSTR *, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpGetNumFiles)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetFileByIndex)(
    HANDLE, DWORD, DWORD *, DWORD *, LPCWSTR *, LPCWSTR *, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpGetReportFinalConsent)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetUploadTime)(HANDLE, FILETIME *);
typedef HRESULT (WINAPI *fn_WerpGetBucketId)(HANDLE, HANDLE *);
typedef LPCWSTR (WINAPI *fn_WerpGetWerStringData)(HANDLE);
typedef void    (WINAPI *fn_WerpDestroyWerString)(HANDLE *);

typedef HRESULT (WINAPI *fn_WerpOpenMachineArchive)(HANDLE *);
typedef HRESULT (WINAPI *fn_WerpOpenMachineQueue)(HANDLE *);
typedef void    (WINAPI *fn_WerpCloseStore)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpEnumerateStoreStart)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpEnumerateStoreNext)(HANDLE, HANDLE *);
typedef HRESULT (WINAPI *fn_WerpLoadReport)(HANDLE, LPCWSTR, HANDLE *, DWORD, BOOL);
typedef HRESULT (WINAPI *fn_WerpGetStoreLocation)(HANDLE, LPWSTR, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetStoreType)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpDeleteReport)(HANDLE, LPCWSTR);
typedef HRESULT (WINAPI *fn_WerpGetTextFromReport)(HANDLE, LPCWSTR, LPCWSTR *);

#define HR_OK                  ((HRESULT)0x00000000L)
#define HR_FALSE               ((HRESULT)0x00000001L)
#define HR_NO_MORE_FILES       ((HRESULT)0x80070012L)
#define HR_INVALIDARG          ((HRESULT)0x80070057L)
#define HR_INSUFFICIENT_BUFFER ((HRESULT)0x8007007AL)
#define HR_NOT_FOUND           ((HRESULT)0x80070490L)
#define HR_INVALID_STATE       ((HRESULT)0x8007139FL)

#define E_STORE_MACHINE_ARCHIVE 2u
#define E_STORE_MACHINE_QUEUE   3u
#define WER_REP_APP_CRASH       2u

static int write_utf16le_file(LPCWSTR path, const WCHAR *text, int with_bom) {
    HANDLE fh = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                            FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    BOOL ok = TRUE;
    DWORD written = 0;
    if (with_bom) {
        uint16_t bom = 0xFEFFu;
        ok = WriteFile(fh, &bom, 2, &written, NULL) && written == 2;
    }
    if (ok) {
        DWORD bytes = (DWORD)(wcslen(text) * sizeof(WCHAR));
        ok = WriteFile(fh, text, bytes, &written, NULL) && written == bytes;
    }
    if (!CloseHandle(fh)) ok = FALSE;
    return ok ? 1 : 0;
}

static int write_ascii_file(LPCWSTR path, const char *text) {
    HANDLE fh = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                            FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    DWORD len = (DWORD)strlen(text);
    DWORD written = 0;
    BOOL ok = WriteFile(fh, text, len, &written, NULL) && written == len;
    if (!CloseHandle(fh)) ok = FALSE;
    return ok ? 1 : 0;
}

static int join_path(WCHAR *dst, size_t cap, LPCWSTR a, LPCWSTR b) {
    size_t la = wcslen(a);
    size_t lb = wcslen(b);
    while (la > 0 && (a[la - 1] == L'\\' || a[la - 1] == L'/')) la--;
    if (la + 1 + lb + 1 > cap) return 0;
    wmemcpy(dst, a, la);
    dst[la] = L'\\';
    wmemcpy(dst + la + 1, b, lb + 1);
    return 1;
}
#define join2(dst, cap, a, b) CHECK(join_path(dst, cap, a, b))

static int ends_with_w(LPCWSTR s, LPCWSTR suffix) {
    size_t ls = wcslen(s);
    size_t lf = wcslen(suffix);
    if (ls < lf) return 0;
    return wcscmp(s + ls - lf, suffix) == 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE wer = LoadLibraryA("wer.dll");
    CHECK(k32 != NULL && wer != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(wer));

    fn_WerReportCloseHandle pWerReportCloseHandle =
        (fn_WerReportCloseHandle)(void *)GetProcAddress(wer, "WerReportCloseHandle");
    fn_WerpGetEventType pWerpGetEventType =
        (fn_WerpGetEventType)(void *)GetProcAddress(wer, "WerpGetEventType");
    fn_WerpGetReportType pWerpGetReportType =
        (fn_WerpGetReportType)(void *)GetProcAddress(wer, "WerpGetReportType");
    fn_WerpGetReportFlags pWerpGetReportFlags =
        (fn_WerpGetReportFlags)(void *)GetProcAddress(wer, "WerpGetReportFlags");
    fn_WerpGetReportInformation pWerpGetReportInformation =
        (fn_WerpGetReportInformation)(void *)GetProcAddress(wer, "WerpGetReportInformation");
    fn_WerpGetReportTime pWerpGetReportTime =
        (fn_WerpGetReportTime)(void *)GetProcAddress(wer, "WerpGetReportTime");
    fn_WerpGetNumSigParams pWerpGetNumSigParams =
        (fn_WerpGetNumSigParams)(void *)GetProcAddress(wer, "WerpGetNumSigParams");
    fn_WerpGetSigParamByIndex pWerpGetSigParamByIndex =
        (fn_WerpGetSigParamByIndex)(void *)GetProcAddress(wer, "WerpGetSigParamByIndex");
    fn_WerpGetUIParamByIndex pWerpGetUIParamByIndex =
        (fn_WerpGetUIParamByIndex)(void *)GetProcAddress(wer, "WerpGetUIParamByIndex");
    fn_WerpGetDynamicParameter pWerpGetDynamicParameter =
        (fn_WerpGetDynamicParameter)(void *)GetProcAddress(wer, "WerpGetDynamicParameter");
    fn_WerpGetNumFiles pWerpGetNumFiles =
        (fn_WerpGetNumFiles)(void *)GetProcAddress(wer, "WerpGetNumFiles");
    fn_WerpGetFileByIndex pWerpGetFileByIndex =
        (fn_WerpGetFileByIndex)(void *)GetProcAddress(wer, "WerpGetFileByIndex");
    fn_WerpGetReportFinalConsent pWerpGetReportFinalConsent =
        (fn_WerpGetReportFinalConsent)(void *)GetProcAddress(wer, "WerpGetReportFinalConsent");
    fn_WerpGetUploadTime pWerpGetUploadTime =
        (fn_WerpGetUploadTime)(void *)GetProcAddress(wer, "WerpGetUploadTime");
    fn_WerpGetBucketId pWerpGetBucketId =
        (fn_WerpGetBucketId)(void *)GetProcAddress(wer, "WerpGetBucketId");
    fn_WerpGetWerStringData pWerpGetWerStringData =
        (fn_WerpGetWerStringData)(void *)GetProcAddress(wer, "WerpGetWerStringData");
    fn_WerpDestroyWerString pWerpDestroyWerString =
        (fn_WerpDestroyWerString)(void *)GetProcAddress(wer, "WerpDestroyWerString");

    fn_WerpOpenMachineArchive pWerpOpenMachineArchive =
        (fn_WerpOpenMachineArchive)(void *)GetProcAddress(wer, "WerpOpenMachineArchive");
    fn_WerpOpenMachineQueue pWerpOpenMachineQueue =
        (fn_WerpOpenMachineQueue)(void *)GetProcAddress(wer, "WerpOpenMachineQueue");
    fn_WerpCloseStore pWerpCloseStore =
        (fn_WerpCloseStore)(void *)GetProcAddress(wer, "WerpCloseStore");
    fn_WerpEnumerateStoreStart pWerpEnumerateStoreStart =
        (fn_WerpEnumerateStoreStart)(void *)GetProcAddress(wer, "WerpEnumerateStoreStart");
    fn_WerpEnumerateStoreNext pWerpEnumerateStoreNext =
        (fn_WerpEnumerateStoreNext)(void *)GetProcAddress(wer, "WerpEnumerateStoreNext");
    fn_WerpLoadReport pWerpLoadReport =
        (fn_WerpLoadReport)(void *)GetProcAddress(wer, "WerpLoadReport");
    fn_WerpGetStoreLocation pWerpGetStoreLocation =
        (fn_WerpGetStoreLocation)(void *)GetProcAddress(wer, "WerpGetStoreLocation");
    fn_WerpGetStoreType pWerpGetStoreType =
        (fn_WerpGetStoreType)(void *)GetProcAddress(wer, "WerpGetStoreType");
    fn_WerpDeleteReport pWerpDeleteReport =
        (fn_WerpDeleteReport)(void *)GetProcAddress(wer, "WerpDeleteReport");
    fn_WerpGetTextFromReport pWerpGetTextFromReport =
        (fn_WerpGetTextFromReport)(void *)GetProcAddress(wer, "WerpGetTextFromReport");

    CHECK(pWerReportCloseHandle && pWerpGetEventType && pWerpGetReportType);
    CHECK(pWerpGetReportFlags && pWerpGetReportInformation && pWerpGetReportTime);
    CHECK(pWerpGetNumSigParams && pWerpGetSigParamByIndex && pWerpGetUIParamByIndex);
    CHECK(pWerpGetDynamicParameter && pWerpGetNumFiles && pWerpGetFileByIndex);
    CHECK(pWerpGetReportFinalConsent && pWerpGetUploadTime && pWerpGetBucketId);
    CHECK(pWerpGetWerStringData && pWerpDestroyWerString);
    CHECK(pWerpOpenMachineArchive && pWerpOpenMachineQueue && pWerpCloseStore);
    CHECK(pWerpEnumerateStoreStart && pWerpEnumerateStoreNext);
    CHECK(pWerpLoadReport && pWerpGetStoreLocation && pWerpGetStoreType && pWerpDeleteReport);
    CHECK(pWerpGetTextFromReport);

    WCHAR saved_allusers[MAX_PATH];
    DWORD saved_len = GetEnvironmentVariableW(L"ALLUSERSPROFILE", saved_allusers, MAX_PATH);
    int had_allusers = (saved_len > 0 && saved_len < MAX_PATH);

    WCHAR tmp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 96);

    WCHAR root[MAX_PATH], d_ms[MAX_PATH], d_win[MAX_PATH], d_wer[MAX_PATH];
    WCHAR d_queue[MAX_PATH], d_arch[MAX_PATH];
    WCHAR q_rep1[MAX_PATH], q_rep2[MAX_PATH], q_skip[MAX_PATH], a_rep1[MAX_PATH];
    WCHAR f_q1_wer[MAX_PATH], f_q1_log[MAX_PATH], f_q2_wer[MAX_PATH], f_a1_wer[MAX_PATH];

    join2(root, MAX_PATH, tmp_dir, L"wer_store58_guest");
    join2(d_ms, MAX_PATH, root, L"Microsoft");
    join2(d_win, MAX_PATH, d_ms, L"Windows");
    join2(d_wer, MAX_PATH, d_win, L"WER");
    join2(d_queue, MAX_PATH, d_wer, L"ReportQueue");
    join2(d_arch, MAX_PATH, d_wer, L"ReportArchive");
    join2(q_rep1, MAX_PATH, d_queue, L"AppCrash_guest.exe_1111_2222_3333");
    join2(q_rep2, MAX_PATH, d_queue, L"AppCrash_guest.exe_4444_5555_6666");
    join2(q_skip, MAX_PATH, d_queue, L"ignored_dir");
    join2(a_rep1, MAX_PATH, d_arch, L"AppHang_arch.exe_aaaa_bbbb_cccc");

    CreateDirectoryW(root, NULL);
    CreateDirectoryW(d_ms, NULL);
    CreateDirectoryW(d_win, NULL);
    CreateDirectoryW(d_wer, NULL);
    CreateDirectoryW(d_queue, NULL);
    CreateDirectoryW(d_arch, NULL);
    CreateDirectoryW(q_rep1, NULL);
    CreateDirectoryW(q_rep2, NULL);
    CreateDirectoryW(q_skip, NULL);
    CreateDirectoryW(a_rep1, NULL);

    join2(f_q1_wer, MAX_PATH, q_rep1, L"Report.wer");
    join2(f_q1_log, MAX_PATH, q_rep1, L"diag.log");
    join2(f_q2_wer, MAX_PATH, q_rep2, L"Report.wer");
    join2(f_a1_wer, MAX_PATH, a_rep1, L"Report.wer");

    static const WCHAR kWerQ1[] =
        L"Version=1\r\n"
        L"EventType=APPCRASH\r\n"
        L"EventTime=133500000000000000\r\n"
        L"ReportType=2\r\n"
        L"Consent=2\r\n"
        L"UploadTime=133500000001234567\r\n"
        L"ReportFlags=537407744\r\n"
        L"FriendlyEventName=Stopped working\r\n"
        L"ConsentKey=APPCRASH\r\n"
        L"AppName=guest.exe\r\n"
        L"AppPath=C:\\App\\guest.exe\r\n"
        L"ReportDescription=Guest local report\r\n"
        L"Response.BucketId=bucket_store58\r\n"
        L"Sig[0].Name=Application Name\r\n"
        L"Sig[0].Value=guest.exe\r\n"
        L"Sig[1].Name=Fault Module\r\n"
        L"Sig[1].Value=engine.dll\r\n"
        L"DynamicSig[22].Name=CustomTag\r\n"
        L"DynamicSig[22].Value=GuestVal58\r\n"
        L"UI[1]=Guest Header\r\n"
        L"File[0].Type=5\r\n"
        L"File[0].Flags=0\r\n"
        L"File[0].Path=C:\\orig\\diag.log\r\n"
        L"State[0].Key=SessionNote\r\n"
        L"State[0].Value=StateVal58\r\n";

    static const WCHAR kWerQ2[] =
        L"Version=1\r\n"
        L"EventType=BEX64\r\n"
        L"ReportType=2\r\n";

    static const WCHAR kWerA1[] =
        L"Version=1\r\n"
        L"EventType=AppHangB1\r\n"
        L"ReportType=3\r\n"
        L"State[0].Key=ArchiveNote\r\n"
        L"State[0].Value=ArchVal58\r\n";

    CHECK(write_utf16le_file(f_q1_wer, kWerQ1, 1));
    CHECK(write_ascii_file(f_q1_log, "GUEST-LOG-58"));
    CHECK(write_utf16le_file(f_q2_wer, kWerQ2, 0));
    CHECK(write_utf16le_file(f_a1_wer, kWerA1, 1));

    CHECK(SetEnvironmentVariableW(L"ALLUSERSPROFILE", root));

    /* 1. Open MachineQueue (unaligned out ptr) & enumerate store entries. */
    BYTE hq_raw[sizeof(HANDLE) + 2];
    memset(hq_raw, 0xA5, sizeof(hq_raw));
    CHECK(pWerpOpenMachineQueue(NULL) == HR_INVALIDARG);
    CHECK(pWerpOpenMachineQueue((HANDLE *)(void *)(hq_raw + 1)) == HR_OK);
    CHECK(hq_raw[0] == 0xA5 && hq_raw[1 + sizeof(HANDLE)] == 0xA5);
    HANDLE hq = NULL;
    memcpy(&hq, hq_raw + 1, sizeof(hq));
    CHECK(hq != NULL);

    CHECK(pWerpEnumerateStoreStart(NULL) == HR_INVALIDARG);
    CHECK(pWerpEnumerateStoreStart(INVALID_HANDLE_VALUE) == HR_INVALIDARG);
    CHECK(pWerpEnumerateStoreStart(hq) == HR_OK);

    HANDLE hkey = NULL;
    int seen_q1 = 0, seen_q2 = 0, count_q = 0;
    for (;;) {
        HRESULT hr = pWerpEnumerateStoreNext(hq, &hkey);
        if (hr == HR_NO_MORE_FILES) break;
        CHECK(hr == HR_OK && hkey != NULL);
        LPCWSTR ks = pWerpGetWerStringData(hkey);
        CHECK(ks != NULL);
        if (ends_with_w(ks, L"AppCrash_guest.exe_1111_2222_3333")) seen_q1 = 1;
        if (ends_with_w(ks, L"AppCrash_guest.exe_4444_5555_6666")) seen_q2 = 1;
        count_q++;
    }
    CHECK(count_q == 2 && seen_q1 && seen_q2);
    pWerpDestroyWerString(&hkey);
    CHECK(hkey == NULL);

    /* NULL phReportKey advances enumeration without allocating a string. */
    CHECK(pWerpEnumerateStoreStart(hq) == HR_OK);
    CHECK(pWerpEnumerateStoreNext(hq, NULL) == HR_OK);
    CHECK(pWerpEnumerateStoreNext(hq, NULL) == HR_OK);
    CHECK(pWerpEnumerateStoreNext(hq, NULL) == HR_NO_MORE_FILES);

    /* 2. Load report 1 from MachineQueue & verify all report/store/state APIs. */
    HANDLE hrep = NULL;
    CHECK(pWerpLoadReport(hq, NULL, &hrep, 0, FALSE) == HR_INVALIDARG);
    CHECK(pWerpLoadReport(hq, q_rep1, NULL, 0, FALSE) == HR_INVALIDARG);
    CHECK(pWerpLoadReport(hq, q_rep1, &hrep, 0, FALSE) == HR_OK);
    CHECK(hrep != NULL);

    {
        LPCWSTR ev = NULL;
        CHECK(pWerpGetEventType(hrep, &ev) == HR_OK && ev && wcscmp(ev, L"APPCRASH") == 0);

        DWORD rtype = 0, rflags = 0, consent = 0;
        CHECK(pWerpGetReportType(hrep, &rtype) == HR_OK && rtype == WER_REP_APP_CRASH);
        CHECK(pWerpGetReportFlags(hrep, &rflags) == HR_OK && rflags == 0x20083100u);
        CHECK(pWerpGetReportFinalConsent(hrep, &consent) == HR_OK && consent == 2u);

        FILETIME rft, uft;
        CHECK(pWerpGetReportTime(hrep, &rft) == HR_OK);
        uint64_t rft64 = ((uint64_t)rft.dwHighDateTime << 32) | rft.dwLowDateTime;
        CHECK(rft64 == 133500000000000000ULL);
        CHECK(pWerpGetUploadTime(hrep, &uft) == HR_OK);
        uint64_t uft64 = ((uint64_t)uft.dwHighDateTime << 32) | uft.dwLowDateTime;
        CHECK(uft64 == 133500000001234567ULL);

        HANDLE hbucket = NULL;
        CHECK(pWerpGetBucketId(hrep, &hbucket) == HR_OK && hbucket != NULL);
        LPCWSTR bstr = pWerpGetWerStringData(hbucket);
        CHECK(bstr && wcscmp(bstr, L"bucket_store58") == 0);
        pWerpDestroyWerString(&hbucket);

        WER_REPORT_INFO_LOCAL *info = NULL;
        CHECK(pWerpGetReportInformation(hrep, &info) == HR_OK && info != NULL);
        CHECK(wcscmp(info->wzApplicationName, L"guest.exe") == 0);
        CHECK(wcscmp(info->wzFriendlyEventName, L"Stopped working") == 0);

        DWORD nsig = 0;
        LPCWSTR sval = NULL, sname = NULL;
        CHECK(pWerpGetNumSigParams(hrep, &nsig) == HR_OK && nsig == 2u);
        CHECK(pWerpGetSigParamByIndex(hrep, 1, &sval, &sname) == HR_OK);
        CHECK(sname && wcscmp(sname, L"Fault Module") == 0);
        CHECK(sval && wcscmp(sval, L"engine.dll") == 0);

        LPCWSTR dname = NULL, dval = NULL;
        CHECK(pWerpGetDynamicParameter(hrep, 22, &dname, &dval) == HR_OK);
        CHECK(dname && wcscmp(dname, L"CustomTag") == 0);
        CHECK(dval && wcscmp(dval, L"GuestVal58") == 0);

        LPCWSTR uival = NULL;
        CHECK(pWerpGetUIParamByIndex(hrep, 1, &uival) == HR_OK);
        CHECK(uival && wcscmp(uival, L"Guest Header") == 0);

        DWORD nfiles = 0;
        LPCWSTR fpath = NULL;
        CHECK(pWerpGetNumFiles(hrep, &nfiles) == HR_OK && nfiles == 1u);
        CHECK(pWerpGetFileByIndex(hrep, 0, NULL, NULL, NULL, &fpath, NULL) == HR_OK);
        CHECK(fpath && wcscmp(fpath, f_q1_log) == 0);

        /* Store location & store type with unaligned outputs. */
        BYTE cch_raw[sizeof(DWORD) + 2];
        memset(cch_raw, 0x5A, sizeof(cch_raw));
        DWORD zero_cch = 0;
        memcpy(cch_raw + 1, &zero_cch, sizeof(zero_cch));
        CHECK(pWerpGetStoreLocation(hrep, NULL, (DWORD *)(void *)(cch_raw + 1))
              == HR_INSUFFICIENT_BUFFER);
        CHECK(cch_raw[0] == 0x5A && cch_raw[1 + sizeof(DWORD)] == 0x5A);
        DWORD needed = 0;
        memcpy(&needed, cch_raw + 1, sizeof(needed));
        CHECK(needed == (DWORD)(wcslen(q_rep1) + 1));
        CHECK(needed < MAX_PATH);

        WCHAR loc_buf[MAX_PATH];
        CHECK(pWerpGetStoreLocation(hrep, loc_buf, &needed) == HR_OK);
        CHECK(wcscmp(loc_buf, q_rep1) == 0);

        BYTE st_raw[sizeof(DWORD) + 2];
        memset(st_raw, 0x33, sizeof(st_raw));
        CHECK(pWerpGetStoreType(hrep, (DWORD *)(void *)(st_raw + 1)) == HR_OK);
        DWORD stype = 0;
        memcpy(&stype, st_raw + 1, sizeof(stype));
        CHECK(stype == E_STORE_MACHINE_QUEUE);
        CHECK(st_raw[0] == 0x33 && st_raw[1 + sizeof(DWORD)] == 0x33);

        /* WerpGetTextFromReport (case-insensitive, optional out ptr, miss). */
        BYTE txt_raw[sizeof(LPCWSTR) + 2];
        memset(txt_raw, 0x77, sizeof(txt_raw));
        CHECK(pWerpGetTextFromReport(hrep, L"sessionnote",
                                     (LPCWSTR *)(void *)(txt_raw + 1)) == HR_OK);
        LPCWSTR tval = NULL;
        memcpy(&tval, txt_raw + 1, sizeof(tval));
        CHECK(tval && wcscmp(tval, L"StateVal58") == 0);
        CHECK(pWerpGetTextFromReport(hrep, L"SESSIONNOTE", NULL) == HR_OK);
        CHECK(pWerpGetTextFromReport(hrep, L"MissingKey", &tval) == HR_NOT_FOUND);
        CHECK(pWerpGetTextFromReport(hrep, NULL, &tval) == HR_INVALIDARG);

    }
    CHECK(pWerReportCloseHandle(hrep) == HR_OK);

    /* 3. MachineArchive open, enum, load (no store_location -> S_FALSE / HR_INVALID_STATE). */
    HANDLE ha = NULL;
    CHECK(pWerpOpenMachineArchive(&ha) == HR_OK && ha != NULL);
    HANDLE ha_key = NULL;
    CHECK(pWerpEnumerateStoreNext(ha, &ha_key) == HR_OK && ha_key != NULL);
    LPCWSTR aks = pWerpGetWerStringData(ha_key);
    CHECK(aks && ends_with_w(aks, L"AppHang_arch.exe_aaaa_bbbb_cccc"));
    CHECK(pWerpEnumerateStoreNext(ha, &ha_key) == HR_NO_MORE_FILES);

    HANDLE harch = NULL;
    CHECK(pWerpLoadReport(ha, a_rep1, &harch, 0, FALSE) == HR_OK && harch != NULL);
    {
        DWORD cch = 0, stype = 0;
        LPCWSTR aval = NULL;
        CHECK(pWerpGetStoreLocation(harch, NULL, &cch) == HR_FALSE);
        CHECK(pWerpGetStoreType(harch, &stype) == HR_INVALID_STATE);
        CHECK(pWerpGetTextFromReport(harch, L"archivenote", &aval) == HR_OK);
        CHECK(aval && wcscmp(aval, L"ArchVal58") == 0);
    }
    CHECK(pWerReportCloseHandle(harch) == HR_OK);
    pWerpDestroyWerString(&ha_key);

    /* 4. Standalone file load (hReportStore == NULL, no BOM). */
    HANDLE hdir = NULL;
    CHECK(pWerpLoadReport(NULL, f_q2_wer, &hdir, 0, FALSE) == HR_OK && hdir != NULL);
    {
        LPCWSTR ev = NULL;
        DWORD cch = 0;
        CHECK(pWerpGetEventType(hdir, &ev) == HR_OK && ev && wcscmp(ev, L"BEX64") == 0);
        CHECK(pWerpGetStoreLocation(hdir, NULL, &cch) == HR_FALSE);
    }
    CHECK(pWerReportCloseHandle(hdir) == HR_OK);

    /* 5. WerpDeleteReport validation and genuine deletion. */
    CHECK(pWerpDeleteReport(NULL, q_rep1) == HR_INVALIDARG);
    CHECK(pWerpDeleteReport(hq, NULL) == HR_INVALIDARG);
    CHECK(pWerpDeleteReport(hq, L"short") == HR_INVALIDARG);
    CHECK(pWerpDeleteReport(hq, L"AppCrash_bad*key_1234") == HR_INVALIDARG);
    CHECK(pWerpDeleteReport(hq, q_rep1) == HR_OK);
    CHECK(GetFileAttributesW(q_rep1) == INVALID_FILE_ATTRIBUTES);

    CHECK(pWerpEnumerateStoreStart(hq) == HR_OK);
    CHECK(pWerpEnumerateStoreNext(hq, NULL) == HR_OK);
    CHECK(pWerpEnumerateStoreNext(hq, NULL) == HR_NO_MORE_FILES);

    /* 6. Close store handles and verify closed-handle rejection. */
    pWerpCloseStore(ha);
    pWerpCloseStore(hq);
    pWerpCloseStore(hq);
    pWerpCloseStore(NULL);
    pWerpCloseStore(INVALID_HANDLE_VALUE);
    CHECK(pWerpEnumerateStoreStart(hq) == HR_INVALIDARG);
    CHECK(pWerpEnumerateStoreNext(hq, NULL) == HR_INVALIDARG);
    CHECK(pWerpDeleteReport(hq, q_rep2) == HR_INVALIDARG);

    /* Restore ALLUSERSPROFILE and clean up guest temp tree. */
    SetEnvironmentVariableW(L"ALLUSERSPROFILE", had_allusers ? saved_allusers : NULL);
    DeleteFileW(f_q2_wer);
    RemoveDirectoryW(q_rep2);
    RemoveDirectoryW(q_skip);
    DeleteFileW(f_a1_wer);
    RemoveDirectoryW(a_rep1);
    RemoveDirectoryW(d_queue);
    RemoveDirectoryW(d_arch);
    RemoveDirectoryW(d_wer);
    RemoveDirectoryW(d_win);
    RemoveDirectoryW(d_ms);
    RemoveDirectoryW(root);

    CHECK(FreeLibrary(wer));
    puts("PASS zero_store58");
    return 0;
}
