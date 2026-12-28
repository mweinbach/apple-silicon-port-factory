// Dynamic Win64 guest test for verified guest-local wer.dll per-user report
// store openers:
//   WerpOpenUserArchive, WerpOpenUserQueue.
// Strictly guest-local: exercises both the default guest FOLDERID_LocalAppData
// path and an HKCU-isolated redirected FOLDERID_LocalAppData subtree, verifies
// isolation from machine stores, validates all downstream WER store/report
// consumers and negative/unaligned/read-only cases, and cleans up all temporary
// files, environment variables, and isolated registry state before exiting.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>
#include <wchar.h>

typedef struct {
    DWORD  dwSize;
    HANDLE hProcess;
    WCHAR  wzConsentKey[64];
    WCHAR  wzFriendlyEventName[128];
    WCHAR  wzApplicationName[128];
    WCHAR  wzApplicationPath[260];
    WCHAR  wzDescription[512];
    HWND   hwndParent;
} WER_REPORT_INFO_LOCAL;

_Static_assert(sizeof(WER_REPORT_INFO_LOCAL) == 2208, "WER_REPORT_INFO_LOCAL size");

typedef struct {
    uint32_t d1;
    uint16_t d2;
    uint16_t d3;
    uint8_t  d4[8];
} LOCAL_GUID;

_Static_assert(sizeof(LOCAL_GUID) == 16, "LOCAL_GUID size");

// Targets under test
typedef HRESULT (WINAPI *fn_WerpOpenUserArchive)(HANDLE *);
typedef HRESULT (WINAPI *fn_WerpOpenUserQueue)(HANDLE *);

// Existing wer.dll store, report, and string consumers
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

// Shell / COM / Registry helpers
typedef HRESULT (WINAPI *fn_SHGetKnownFolderPath)(const LOCAL_GUID *, DWORD, HANDLE, PWSTR *);
typedef HRESULT (WINAPI *fn_SHSetKnownFolderPath)(const LOCAL_GUID *, DWORD, HANDLE, LPCWSTR);
typedef void    (WINAPI *fn_CoTaskMemFree)(LPVOID);
typedef LONG    (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG    (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_RegOverridePredefKey)(HKEY, HKEY);
typedef LONG    (WINAPI *fn_RegCloseKey)(HKEY);

#define HR_OK                  ((HRESULT)0x00000000L)
#define HR_FALSE               ((HRESULT)0x00000001L)
#define HR_PATH_NOT_FOUND      ((HRESULT)0x80070003L)
#define HR_NO_MORE_FILES       ((HRESULT)0x80070012L)
#define HR_INVALIDARG          ((HRESULT)0x80070057L)
#define HR_INSUFFICIENT_BUFFER ((HRESULT)0x8007007AL)
#define HR_DIRECTORY           ((HRESULT)0x8007010BL)
#define HR_NOT_FOUND           ((HRESULT)0x80070490L)
#define HR_INVALID_STATE       ((HRESULT)0x8007139FL)

#define E_STORE_USER_ARCHIVE    0u
#define E_STORE_USER_QUEUE      1u
#define E_STORE_MACHINE_ARCHIVE 2u
#define E_STORE_MACHINE_QUEUE   3u
#define WER_REP_APP_CRASH       2u

#define KF_DONT_UNEXPAND        0x00002000u
#define KF_USER_STORE_FLAGS     0x00014000u
#define PAGE_STRIDE             0x4000u

static const LOCAL_GUID kFolderLocalAppData = {
    0xF1B32785u, 0x6FBAu, 0x4FCFu,
    { 0x9Du, 0x55u, 0x7Bu, 0x8Eu, 0x7Fu, 0x15u, 0x70u, 0x91u }
};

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

static int ensure_dir_chain(LPCWSTR path) {
    WCHAR cur[MAX_PATH];
    size_t n = wcslen(path);
    if (n == 0 || n >= MAX_PATH) return 0;
    wmemcpy(cur, path, n + 1);
    for (size_t i = 0; i < n; i++) {
        if ((cur[i] == L'\\' || cur[i] == L'/') && i > 0) {
            if (i == 2 && cur[1] == L':') continue;
            WCHAR saved = cur[i];
            cur[i] = 0;
            CreateDirectoryW(cur, NULL);
            cur[i] = saved;
        }
    }
    if (!CreateDirectoryW(cur, NULL)) {
        DWORD err = GetLastError();
        if (err != ERROR_ALREADY_EXISTS) return 0;
    }
    return 1;
}

static int ends_with_w(LPCWSTR s, LPCWSTR suffix) {
    size_t ls = wcslen(s);
    size_t lf = wcslen(suffix);
    if (ls < lf) return 0;
    return wcscmp(s + ls - lf, suffix) == 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE wer = LoadLibraryA("wer.dll");
    HMODULE shell32 = LoadLibraryA("shell32.dll");
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    HMODULE advapi = LoadLibraryA("advapi32.dll");
    HMODULE wstorage = LoadLibraryA("windows.storage.dll");
    CHECK(k32 && wer && shell32 && ole32 && advapi && wstorage);
    CHECK(is_port_builtin(k32) && is_port_builtin(wer));
    CHECK(is_port_builtin(shell32) && is_port_builtin(advapi) && is_port_builtin(wstorage));

    fn_WerpOpenUserArchive pWerpOpenUserArchive =
        (fn_WerpOpenUserArchive)(void *)GetProcAddress(wer, "WerpOpenUserArchive");
    fn_WerpOpenUserQueue pWerpOpenUserQueue =
        (fn_WerpOpenUserQueue)(void *)GetProcAddress(wer, "WerpOpenUserQueue");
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

    fn_SHGetKnownFolderPath pSHGetKnownFolderPath =
        (fn_SHGetKnownFolderPath)(void *)GetProcAddress(shell32, "SHGetKnownFolderPath");
    fn_SHSetKnownFolderPath pSHSetKnownFolderPath =
        (fn_SHSetKnownFolderPath)(void *)GetProcAddress(wstorage, "SHSetKnownFolderPath");
    fn_CoTaskMemFree pCoTaskMemFree =
        (fn_CoTaskMemFree)(void *)GetProcAddress(ole32, "CoTaskMemFree");
    fn_RegCreateKeyExW pRegCreateKeyExW =
        (fn_RegCreateKeyExW)(void *)GetProcAddress(advapi, "RegCreateKeyExW");
    fn_RegSetValueExW pRegSetValueExW =
        (fn_RegSetValueExW)(void *)GetProcAddress(advapi, "RegSetValueExW");
    fn_RegDeleteTreeW pRegDeleteTreeW =
        (fn_RegDeleteTreeW)(void *)GetProcAddress(advapi, "RegDeleteTreeW");
    fn_RegOverridePredefKey pRegOverridePredefKey =
        (fn_RegOverridePredefKey)(void *)GetProcAddress(advapi, "RegOverridePredefKey");
    fn_RegCloseKey pRegCloseKey =
        (fn_RegCloseKey)(void *)GetProcAddress(advapi, "RegCloseKey");

    CHECK(pWerpOpenUserArchive && pWerpOpenUserQueue);
    CHECK(pWerpOpenMachineArchive && pWerpOpenMachineQueue && pWerpCloseStore);
    CHECK(pWerpEnumerateStoreStart && pWerpEnumerateStoreNext);
    CHECK(pWerpLoadReport && pWerpGetStoreLocation && pWerpGetStoreType && pWerpDeleteReport);
    CHECK(pWerpGetTextFromReport && pWerReportCloseHandle && pWerpGetEventType);
    CHECK(pWerpGetReportType && pWerpGetReportFlags && pWerpGetReportInformation);
    CHECK(pWerpGetReportTime && pWerpGetNumSigParams && pWerpGetSigParamByIndex);
    CHECK(pWerpGetUIParamByIndex && pWerpGetDynamicParameter && pWerpGetNumFiles);
    CHECK(pWerpGetFileByIndex && pWerpGetReportFinalConsent && pWerpGetUploadTime);
    CHECK(pWerpGetBucketId && pWerpGetWerStringData && pWerpDestroyWerString);
    CHECK(pSHGetKnownFolderPath && pSHSetKnownFolderPath && pCoTaskMemFree);
    CHECK(pRegCreateKeyExW && pRegSetValueExW && pRegDeleteTreeW);
    CHECK(pRegOverridePredefKey && pRegCloseKey);

    /* 1. Negative pointer checks: NULL and PAGE_READONLY output pointers. */
    CHECK(pWerpOpenUserArchive(NULL) == HR_INVALIDARG);
    CHECK(pWerpOpenUserQueue(NULL) == HR_INVALIDARG);
    {
        void *ro = VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(pWerpOpenUserArchive((HANDLE *)ro) == HR_INVALIDARG);
        CHECK(pWerpOpenUserQueue((HANDLE *)ro) == HR_INVALIDARG);
        CHECK(VirtualFree(ro, 0, MEM_RELEASE));
    }

    /* 2. Default built-in FOLDERID_LocalAppData path inside guest's temp C:\ drive. */
    {
        PWSTR def_local = NULL;
        CHECK(pSHGetKnownFolderPath(&kFolderLocalAppData, KF_USER_STORE_FLAGS, NULL, &def_local)
              == HR_OK && def_local != NULL);

        WCHAR def_wer[MAX_PATH], def_q[MAX_PATH], def_a[MAX_PATH];
        WCHAR def_q_rep[MAX_PATH], def_a_rep[MAX_PATH];
        WCHAR def_q_wer[MAX_PATH], def_a_wer[MAX_PATH];

        join2(def_wer, MAX_PATH, def_local, L"Microsoft\\Windows\\WER");
        join2(def_q, MAX_PATH, def_wer, L"ReportQueue");
        join2(def_a, MAX_PATH, def_wer, L"ReportArchive");
        join2(def_q_rep, MAX_PATH, def_q, L"AppCrash_defuser.exe_10_20_30");
        join2(def_a_rep, MAX_PATH, def_a, L"AppHang_defarch.exe_aa_bb_cc");
        join2(def_q_wer, MAX_PATH, def_q_rep, L"Report.wer");
        join2(def_a_wer, MAX_PATH, def_a_rep, L"Report.wer");
        pCoTaskMemFree(def_local);

        CHECK(ensure_dir_chain(def_q_rep));
        CHECK(ensure_dir_chain(def_a_rep));
        CHECK(write_utf16le_file(def_q_wer,
            L"Version=1\r\nEventType=APPCRASH\r\nReportType=2\r\nState[0].Key=DefQ\r\nState[0].Value=OkDefQ\r\n", 1));
        CHECK(write_utf16le_file(def_a_wer,
            L"Version=1\r\nEventType=AppHangB1\r\nReportType=3\r\nState[0].Key=DefA\r\nState[0].Value=OkDefA\r\n", 1));

        HANDLE hdq = NULL, hda = NULL;
        CHECK(pWerpOpenUserQueue(&hdq) == HR_OK && hdq != NULL);
        CHECK(pWerpOpenUserArchive(&hda) == HR_OK && hda != NULL);

        HANDLE dk = NULL;
        CHECK(pWerpEnumerateStoreNext(hdq, &dk) == HR_OK && dk != NULL);
        LPCWSTR dks = pWerpGetWerStringData(dk);
        CHECK(dks && ends_with_w(dks, L"AppCrash_defuser.exe_10_20_30"));
        HANDLE hdrep = NULL;
        CHECK(pWerpLoadReport(hdq, dks, &hdrep, 0, FALSE) == HR_OK && hdrep != NULL);
        DWORD st = 99u;
        CHECK(pWerpGetStoreType(hdrep, &st) == HR_OK && st == E_STORE_USER_QUEUE);
        LPCWSTR tv = NULL;
        CHECK(pWerpGetTextFromReport(hdrep, L"defq", &tv) == HR_OK && tv && wcscmp(tv, L"OkDefQ") == 0);
        CHECK(pWerReportCloseHandle(hdrep) == HR_OK);
        CHECK(pWerpDeleteReport(hdq, dks) == HR_OK);
        pWerpDestroyWerString(&dk);

        HANDLE dak = NULL;
        CHECK(pWerpEnumerateStoreNext(hda, &dak) == HR_OK && dak != NULL);
        LPCWSTR daks = pWerpGetWerStringData(dak);
        CHECK(daks && ends_with_w(daks, L"AppHang_defarch.exe_aa_bb_cc"));
        HANDLE harep = NULL;
        CHECK(pWerpLoadReport(hda, daks, &harep, 0, FALSE) == HR_OK && harep != NULL);
        DWORD acch = 0;
        CHECK(pWerpGetStoreLocation(harep, NULL, &acch) == HR_FALSE);
        CHECK(pWerpGetStoreType(harep, &st) == HR_INVALID_STATE);
        CHECK(pWerpGetTextFromReport(harep, L"defa", &tv) == HR_OK && tv && wcscmp(tv, L"OkDefA") == 0);
        CHECK(pWerReportCloseHandle(harep) == HR_OK);
        CHECK(pWerpDeleteReport(hda, daks) == HR_OK);
        pWerpDestroyWerString(&dak);

        pWerpCloseStore(hdq);
        pWerpCloseStore(hda);
    }

    /* 3. Isolate HKCU + ALLUSERSPROFILE to verify redirected user stores and machine isolation. */
    WCHAR hive_name[64];
    swprintf(hive_name, 64, L"WerArchive271Guest_%lu", (unsigned long)GetCurrentProcessId());
    HKEY h_iso = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(HKEY_USERS, hive_name, 0, NULL, 0, KEY_ALL_ACCESS,
                           NULL, &h_iso, &disp) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER, h_iso) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_iso) == ERROR_SUCCESS);

    WCHAR saved_allusers[MAX_PATH];
    DWORD saved_len = GetEnvironmentVariableW(L"ALLUSERSPROFILE", saved_allusers, MAX_PATH);
    int had_allusers = (saved_len > 0 && saved_len < MAX_PATH);

    WCHAR tmp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 120);

    WCHAR sb_root[MAX_PATH], user_root[MAX_PATH], mach_root[MAX_PATH], empty_root[MAX_PATH];
    WCHAR u_q1[MAX_PATH], u_q2[MAX_PATH], u_skip[MAX_PATH], u_a1[MAX_PATH], m_q1[MAX_PATH];
    WCHAR f_uq1_wer[MAX_PATH], f_uq1_log[MAX_PATH], f_uq2_wer[MAX_PATH];
    WCHAR f_ua1_wer[MAX_PATH], f_mq1_wer[MAX_PATH], f_not_dir[MAX_PATH];

    join2(sb_root, MAX_PATH, tmp_dir, L"wer_archive271_guest");
    join2(user_root, MAX_PATH, sb_root, L"UserLocal");
    join2(mach_root, MAX_PATH, sb_root, L"MachineData");
    join2(empty_root, MAX_PATH, sb_root, L"EmptyLocal");

    join2(u_q1, MAX_PATH, user_root, L"Microsoft\\Windows\\WER\\ReportQueue\\AppCrash_uapp.exe_1111_2222_3333");
    join2(u_q2, MAX_PATH, user_root, L"Microsoft\\Windows\\WER\\ReportQueue\\AppCrash_uapp.exe_4444_5555_6666");
    join2(u_skip, MAX_PATH, user_root, L"Microsoft\\Windows\\WER\\ReportQueue\\ignored_dir");
    join2(u_a1, MAX_PATH, user_root, L"Microsoft\\Windows\\WER\\ReportArchive\\AppHang_uarch.exe_aaaa_bbbb_cccc");
    join2(m_q1, MAX_PATH, mach_root, L"Microsoft\\Windows\\WER\\ReportQueue\\AppCrash_mach.exe_9999_8888_7777");

    CHECK(ensure_dir_chain(u_q1));
    CHECK(ensure_dir_chain(u_q2));
    CHECK(ensure_dir_chain(u_skip));
    CHECK(ensure_dir_chain(u_a1));
    CHECK(ensure_dir_chain(m_q1));
    CHECK(ensure_dir_chain(empty_root));

    join2(f_uq1_wer, MAX_PATH, u_q1, L"Report.wer");
    join2(f_uq1_log, MAX_PATH, u_q1, L"diag_u.log");
    join2(f_uq2_wer, MAX_PATH, u_q2, L"Report.wer");
    join2(f_ua1_wer, MAX_PATH, u_a1, L"Report.wer");
    join2(f_mq1_wer, MAX_PATH, m_q1, L"Report.wer");
    join2(f_not_dir, MAX_PATH, empty_root, L"not_a_dir.txt");

    static const WCHAR kWerUQ1[] =
        L"Version=1\r\n"
        L"EventType=APPCRASH\r\n"
        L"EventTime=133500000000000000\r\n"
        L"ReportType=2\r\n"
        L"Consent=2\r\n"
        L"UploadTime=133500000001234567\r\n"
        L"ReportFlags=537407744\r\n"
        L"FriendlyEventName=User app stopped working\r\n"
        L"ConsentKey=APPCRASH\r\n"
        L"AppName=uapp.exe\r\n"
        L"AppPath=C:\\Users\\guest\\uapp.exe\r\n"
        L"ReportDescription=Guest user report 271\r\n"
        L"Response.BucketId=bucket_archive271\r\n"
        L"Sig[0].Name=Application Name\r\n"
        L"Sig[0].Value=uapp.exe\r\n"
        L"Sig[1].Name=Fault Module\r\n"
        L"Sig[1].Value=ucore.dll\r\n"
        L"DynamicSig[22].Name=UserTag\r\n"
        L"DynamicSig[22].Value=UserVal271\r\n"
        L"UI[1]=User Header\r\n"
        L"File[0].Type=5\r\n"
        L"File[0].Flags=0\r\n"
        L"File[0].Path=C:\\orig\\diag_u.log\r\n"
        L"State[0].Key=UserNote\r\n"
        L"State[0].Value=UserStateVal271\r\n";

    static const WCHAR kWerUQ2[] =
        L"Version=1\r\nEventType=BEX64\r\nReportType=2\r\n";

    static const WCHAR kWerUA1[] =
        L"Version=1\r\nEventType=AppHangB1\r\nReportType=3\r\n"
        L"State[0].Key=UserArchNote\r\nState[0].Value=UserArchVal271\r\n";

    static const WCHAR kWerMQ1[] =
        L"Version=1\r\nEventType=APPCRASH\r\nReportType=2\r\nAppName=mach.exe\r\n";

    CHECK(write_utf16le_file(f_uq1_wer, kWerUQ1, 1));
    CHECK(write_ascii_file(f_uq1_log, "USER-LOG-271"));
    CHECK(write_utf16le_file(f_uq2_wer, kWerUQ2, 0));
    CHECK(write_utf16le_file(f_ua1_wer, kWerUA1, 1));
    CHECK(write_utf16le_file(f_mq1_wer, kWerMQ1, 1));
    CHECK(write_ascii_file(f_not_dir, "regular-file"));

    CHECK(pSHSetKnownFolderPath(&kFolderLocalAppData, KF_DONT_UNEXPAND, NULL, user_root) == HR_OK);
    CHECK(SetEnvironmentVariableW(L"ALLUSERSPROFILE", mach_root));

    /* 4. Open UserQueue (unaligned out ptr + canaries) & enumerate entries. */
    BYTE huq_raw[sizeof(HANDLE) + 2];
    memset(huq_raw, 0xA5, sizeof(huq_raw));
    CHECK(pWerpOpenUserQueue((HANDLE *)(void *)(huq_raw + 1)) == HR_OK);
    CHECK(huq_raw[0] == 0xA5 && huq_raw[1 + sizeof(HANDLE)] == 0xA5);
    HANDLE huq = NULL;
    memcpy(&huq, huq_raw + 1, sizeof(huq));
    CHECK(huq != NULL);

    CHECK(pWerpEnumerateStoreStart(huq) == HR_OK);
    HANDLE hkey = NULL;
    int seen_q1 = 0, seen_q2 = 0, count_q = 0;
    for (;;) {
        HRESULT hr = pWerpEnumerateStoreNext(huq, &hkey);
        if (hr == HR_NO_MORE_FILES) break;
        CHECK(hr == HR_OK && hkey != NULL);
        LPCWSTR ks = pWerpGetWerStringData(hkey);
        CHECK(ks != NULL);
        if (ends_with_w(ks, L"AppCrash_uapp.exe_1111_2222_3333")) seen_q1 = 1;
        if (ends_with_w(ks, L"AppCrash_uapp.exe_4444_5555_6666")) seen_q2 = 1;
        CHECK(!ends_with_w(ks, L"AppCrash_mach.exe_9999_8888_7777"));
        count_q++;
    }
    CHECK(count_q == 2 && seen_q1 && seen_q2);
    pWerpDestroyWerString(&hkey);
    CHECK(hkey == NULL);

    /* Confirm MachineQueue is isolated and returns E_STORE_MACHINE_QUEUE (3). */
    HANDLE hmq = NULL;
    CHECK(pWerpOpenMachineQueue(&hmq) == HR_OK && hmq != NULL);
    HANDLE hmk = NULL;
    CHECK(pWerpEnumerateStoreNext(hmq, &hmk) == HR_OK && hmk != NULL);
    CHECK(ends_with_w(pWerpGetWerStringData(hmk), L"AppCrash_mach.exe_9999_8888_7777"));
    CHECK(pWerpEnumerateStoreNext(hmq, &hmk) == HR_NO_MORE_FILES);
    HANDLE hmrep = NULL;
    CHECK(pWerpLoadReport(hmq, m_q1, &hmrep, 0, FALSE) == HR_OK && hmrep != NULL);
    DWORD mstype = 0;
    CHECK(pWerpGetStoreType(hmrep, &mstype) == HR_OK && mstype == E_STORE_MACHINE_QUEUE);
    CHECK(pWerReportCloseHandle(hmrep) == HR_OK);
    pWerpDestroyWerString(&hmk);
    pWerpCloseStore(hmq);

    /* 5. Load report 1 from UserQueue & verify all report/store/state consumers. */
    HANDLE hrep = NULL;
    CHECK(pWerpLoadReport(huq, u_q1, &hrep, 0, FALSE) == HR_OK && hrep != NULL);
    {
        LPCWSTR ev = NULL;
        CHECK(pWerpGetEventType(hrep, &ev) == HR_OK && ev && wcscmp(ev, L"APPCRASH") == 0);

        DWORD rtype = 0, rflags = 0, consent = 0;
        CHECK(pWerpGetReportType(hrep, &rtype) == HR_OK && rtype == WER_REP_APP_CRASH);
        CHECK(pWerpGetReportFlags(hrep, &rflags) == HR_OK && rflags == 0x20083100u);
        CHECK(pWerpGetReportFinalConsent(hrep, &consent) == HR_OK && consent == 2u);

        FILETIME rft, uft;
        CHECK(pWerpGetReportTime(hrep, &rft) == HR_OK);
        CHECK((((uint64_t)rft.dwHighDateTime << 32) | rft.dwLowDateTime) == 133500000000000000ULL);
        CHECK(pWerpGetUploadTime(hrep, &uft) == HR_OK);
        CHECK((((uint64_t)uft.dwHighDateTime << 32) | uft.dwLowDateTime) == 133500000001234567ULL);

        HANDLE hbucket = NULL;
        CHECK(pWerpGetBucketId(hrep, &hbucket) == HR_OK && hbucket != NULL);
        LPCWSTR bstr = pWerpGetWerStringData(hbucket);
        CHECK(bstr && wcscmp(bstr, L"bucket_archive271") == 0);
        pWerpDestroyWerString(&hbucket);

        WER_REPORT_INFO_LOCAL *info = NULL;
        CHECK(pWerpGetReportInformation(hrep, &info) == HR_OK && info != NULL);
        CHECK(wcscmp(info->wzApplicationName, L"uapp.exe") == 0);
        CHECK(wcscmp(info->wzFriendlyEventName, L"User app stopped working") == 0);

        DWORD nsig = 0;
        LPCWSTR sval = NULL, sname = NULL;
        CHECK(pWerpGetNumSigParams(hrep, &nsig) == HR_OK && nsig == 2u);
        CHECK(pWerpGetSigParamByIndex(hrep, 1, &sval, &sname) == HR_OK);
        CHECK(sname && wcscmp(sname, L"Fault Module") == 0);
        CHECK(sval && wcscmp(sval, L"ucore.dll") == 0);

        LPCWSTR dname = NULL, dval = NULL;
        CHECK(pWerpGetDynamicParameter(hrep, 22, &dname, &dval) == HR_OK);
        CHECK(dname && wcscmp(dname, L"UserTag") == 0);
        CHECK(dval && wcscmp(dval, L"UserVal271") == 0);

        LPCWSTR uival = NULL;
        CHECK(pWerpGetUIParamByIndex(hrep, 1, &uival) == HR_OK);
        CHECK(uival && wcscmp(uival, L"User Header") == 0);

        DWORD nfiles = 0;
        LPCWSTR fpath = NULL;
        CHECK(pWerpGetNumFiles(hrep, &nfiles) == HR_OK && nfiles == 1u);
        CHECK(pWerpGetFileByIndex(hrep, 0, NULL, NULL, NULL, &fpath, NULL) == HR_OK);
        CHECK(fpath && wcscmp(fpath, f_uq1_log) == 0);

        /* Store location & store type (E_STORE_USER_QUEUE == 1) with unaligned outputs. */
        BYTE cch_raw[sizeof(DWORD) + 2];
        memset(cch_raw, 0x5A, sizeof(cch_raw));
        DWORD zero_cch = 0;
        memcpy(cch_raw + 1, &zero_cch, sizeof(zero_cch));
        CHECK(pWerpGetStoreLocation(hrep, NULL, (DWORD *)(void *)(cch_raw + 1))
              == HR_INSUFFICIENT_BUFFER);
        CHECK(cch_raw[0] == 0x5A && cch_raw[1 + sizeof(DWORD)] == 0x5A);
        DWORD needed = 0;
        memcpy(&needed, cch_raw + 1, sizeof(needed));
        CHECK(needed == (DWORD)(wcslen(u_q1) + 1) && needed < MAX_PATH);

        WCHAR loc_buf[MAX_PATH];
        CHECK(pWerpGetStoreLocation(hrep, loc_buf, &needed) == HR_OK);
        CHECK(wcscmp(loc_buf, u_q1) == 0);

        BYTE st_raw[sizeof(DWORD) + 2];
        memset(st_raw, 0x33, sizeof(st_raw));
        CHECK(pWerpGetStoreType(hrep, (DWORD *)(void *)(st_raw + 1)) == HR_OK);
        DWORD stype = 99u;
        memcpy(&stype, st_raw + 1, sizeof(stype));
        CHECK(stype == E_STORE_USER_QUEUE);
        CHECK(st_raw[0] == 0x33 && st_raw[1 + sizeof(DWORD)] == 0x33);

        BYTE txt_raw[sizeof(LPCWSTR) + 2];
        memset(txt_raw, 0x77, sizeof(txt_raw));
        CHECK(pWerpGetTextFromReport(hrep, L"usernote",
                                     (LPCWSTR *)(void *)(txt_raw + 1)) == HR_OK);
        LPCWSTR tval = NULL;
        memcpy(&tval, txt_raw + 1, sizeof(tval));
        CHECK(tval && wcscmp(tval, L"UserStateVal271") == 0);
        CHECK(pWerpGetTextFromReport(hrep, L"USERNOTE", NULL) == HR_OK);
        CHECK(pWerpGetTextFromReport(hrep, L"MissingKey", &tval) == HR_NOT_FOUND);
    }
    CHECK(pWerReportCloseHandle(hrep) == HR_OK);

    /* 6. Open UserArchive (unaligned out ptr), enumerate, load, verify archive behavior. */
    BYTE hua_raw[sizeof(HANDLE) + 2];
    memset(hua_raw, 0xC3, sizeof(hua_raw));
    CHECK(pWerpOpenUserArchive((HANDLE *)(void *)(hua_raw + 1)) == HR_OK);
    CHECK(hua_raw[0] == 0xC3 && hua_raw[1 + sizeof(HANDLE)] == 0xC3);
    HANDLE hua = NULL;
    memcpy(&hua, hua_raw + 1, sizeof(hua));
    CHECK(hua != NULL);

    HANDLE ha_key = NULL;
    CHECK(pWerpEnumerateStoreNext(hua, &ha_key) == HR_OK && ha_key != NULL);
    LPCWSTR aks = pWerpGetWerStringData(ha_key);
    CHECK(aks && ends_with_w(aks, L"AppHang_uarch.exe_aaaa_bbbb_cccc"));
    HANDLE harch = NULL;
    CHECK(pWerpLoadReport(hua, aks, &harch, 0, FALSE) == HR_OK && harch != NULL);
    /* Next clears the WER_STRING and invalidates its borrowed data. */
    CHECK(pWerpEnumerateStoreNext(hua, &ha_key) == HR_NO_MORE_FILES);
    {
        DWORD cch = 0, stype = 0;
        LPCWSTR aval = NULL;
        CHECK(pWerpGetStoreLocation(harch, NULL, &cch) == HR_FALSE);
        CHECK(pWerpGetStoreType(harch, &stype) == HR_INVALID_STATE);
        CHECK(pWerpGetTextFromReport(harch, L"userarchnote", &aval) == HR_OK);
        CHECK(aval && wcscmp(aval, L"UserArchVal271") == 0);
    }
    CHECK(pWerReportCloseHandle(harch) == HR_OK);
    pWerpDestroyWerString(&ha_key);

    /* 7. Delete report 1 from UserQueue and verify re-enumeration + post-close rejection. */
    CHECK(pWerpDeleteReport(huq, L"short") == HR_INVALIDARG);
    CHECK(pWerpDeleteReport(huq, L"AppCrash_bad*key_1234") == HR_INVALIDARG);
    CHECK(pWerpDeleteReport(huq, u_q1) == HR_OK);
    CHECK(GetFileAttributesW(u_q1) == INVALID_FILE_ATTRIBUTES);

    CHECK(pWerpEnumerateStoreStart(huq) == HR_OK);
    CHECK(pWerpEnumerateStoreNext(huq, NULL) == HR_OK);
    CHECK(pWerpEnumerateStoreNext(huq, NULL) == HR_NO_MORE_FILES);

    pWerpCloseStore(hua);
    pWerpCloseStore(huq);
    pWerpCloseStore(huq);
    CHECK(pWerpEnumerateStoreStart(huq) == HR_INVALIDARG);
    CHECK(pWerpEnumerateStoreNext(hua, NULL) == HR_INVALIDARG);
    CHECK(pWerpDeleteReport(huq, u_q2) == HR_INVALIDARG);

    /* 8. Negative store-directory & invalid redirect tests under isolated HKCU. */
    CHECK(pSHSetKnownFolderPath(&kFolderLocalAppData, KF_DONT_UNEXPAND, NULL, empty_root) == HR_OK);
    {
        HANDLE h_empty_a = NULL, h_empty_q = NULL;
        CHECK(pWerpOpenUserArchive(&h_empty_a) == HR_OK && h_empty_a != NULL);
        CHECK(pWerpOpenUserQueue(&h_empty_q) == HR_OK && h_empty_q != NULL);
        CHECK(pWerpEnumerateStoreNext(h_empty_a, NULL) == HR_PATH_NOT_FOUND);
        CHECK(pWerpEnumerateStoreNext(h_empty_q, NULL) == HR_PATH_NOT_FOUND);
        pWerpCloseStore(h_empty_a);
        pWerpCloseStore(h_empty_q);
    }
    {
        HKEY husf = NULL;
        CHECK(pRegCreateKeyExW(
                  HKEY_CURRENT_USER,
                  L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders",
                  0, NULL, 0, KEY_ALL_ACCESS, NULL, &husf, NULL) == ERROR_SUCCESS);
        DWORD bytes = (DWORD)((wcslen(f_not_dir) + 1) * sizeof(WCHAR));
        CHECK(pRegSetValueExW(husf, L"Local AppData", 0, REG_SZ,
                              (const BYTE *)f_not_dir, bytes) == ERROR_SUCCESS);
        CHECK(pRegCloseKey(husf) == ERROR_SUCCESS);

        HANDLE out_a = (HANDLE)(uintptr_t)0xDEAD;
        HANDLE out_q = (HANDLE)(uintptr_t)0xBEEF;
        CHECK(pWerpOpenUserArchive(&out_a) == HR_DIRECTORY && out_a == NULL);
        CHECK(pWerpOpenUserQueue(&out_q) == HR_DIRECTORY && out_q == NULL);
    }

    /* Restore HKCU, ALLUSERSPROFILE, and remove guest temp files. */
    CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER, NULL) == ERROR_SUCCESS);
    CHECK(pRegDeleteTreeW(HKEY_USERS, hive_name) == ERROR_SUCCESS);
    SetEnvironmentVariableW(L"ALLUSERSPROFILE", had_allusers ? saved_allusers : NULL);

    DeleteFileW(f_uq2_wer);
    RemoveDirectoryW(u_q2);
    RemoveDirectoryW(u_skip);
    DeleteFileW(f_ua1_wer);
    RemoveDirectoryW(u_a1);
    DeleteFileW(f_mq1_wer);
    RemoveDirectoryW(m_q1);
    DeleteFileW(f_not_dir);
    RemoveDirectoryW(empty_root);

    WCHAR clean[MAX_PATH];
    join2(clean, MAX_PATH, user_root, L"Microsoft\\Windows\\WER\\ReportQueue"); RemoveDirectoryW(clean);
    join2(clean, MAX_PATH, user_root, L"Microsoft\\Windows\\WER\\ReportArchive"); RemoveDirectoryW(clean);
    join2(clean, MAX_PATH, user_root, L"Microsoft\\Windows\\WER"); RemoveDirectoryW(clean);
    join2(clean, MAX_PATH, user_root, L"Microsoft\\Windows"); RemoveDirectoryW(clean);
    join2(clean, MAX_PATH, user_root, L"Microsoft"); RemoveDirectoryW(clean);
    RemoveDirectoryW(user_root);

    join2(clean, MAX_PATH, mach_root, L"Microsoft\\Windows\\WER\\ReportQueue"); RemoveDirectoryW(clean);
    join2(clean, MAX_PATH, mach_root, L"Microsoft\\Windows\\WER"); RemoveDirectoryW(clean);
    join2(clean, MAX_PATH, mach_root, L"Microsoft\\Windows"); RemoveDirectoryW(clean);
    join2(clean, MAX_PATH, mach_root, L"Microsoft"); RemoveDirectoryW(clean);
    RemoveDirectoryW(mach_root);
    RemoveDirectoryW(sb_root);

    CHECK(FreeLibrary(wstorage));
    CHECK(FreeLibrary(advapi));
    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(shell32));
    CHECK(FreeLibrary(wer));
    puts("PASS zero_archive271");
    return 0;
}
