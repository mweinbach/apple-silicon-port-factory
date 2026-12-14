// Dynamic Win64 guest test for verified guest-local wer.dll report metadata
// and helper exports:
//   WerpGetEventType, WerpSetEventName, WerpGetReportType,
//   WerpGetReportFlags, WerpSetReportFlags,
//   WerpGetReportInformation, WerpSetReportInformation,
//   WerpGetReportTime, WerpSetReportTime,
//   WerpGetNumSigParams, WerpGetSigParamByIndex, WerpGetUIParamByIndex,
//   WerpSetDynamicParameter, WerpGetDynamicParameter,
//   WerpAddFile, WerpGetNumFiles, WerpGetFileByIndex, WerpGetFilePathByIndex.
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

typedef HRESULT (WINAPI *fn_WerReportCreate)(LPCWSTR, DWORD, const void *, HANDLE *);
typedef HRESULT (WINAPI *fn_WerReportSetParameter)(HANDLE, DWORD, LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *fn_WerReportAddFile)(HANDLE, LPCWSTR, DWORD, DWORD);
typedef HRESULT (WINAPI *fn_WerReportSetUIOption)(HANDLE, DWORD, LPCWSTR);
typedef HRESULT (WINAPI *fn_WerReportCloseHandle)(HANDLE);

typedef HRESULT (WINAPI *fn_WerpGetEventType)(HANDLE, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpSetEventName)(HANDLE, LPCWSTR);
typedef HRESULT (WINAPI *fn_WerpGetReportType)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetReportFlags)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpSetReportFlags)(HANDLE, DWORD);
typedef HRESULT (WINAPI *fn_WerpGetReportInformation)(HANDLE, WER_REPORT_INFO_LOCAL **);
typedef HRESULT (WINAPI *fn_WerpSetReportInformation)(HANDLE, const void *);
typedef HRESULT (WINAPI *fn_WerpGetReportTime)(HANDLE, FILETIME *);
typedef HRESULT (WINAPI *fn_WerpSetReportTime)(HANDLE, const FILETIME *);
typedef HRESULT (WINAPI *fn_WerpGetNumSigParams)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetSigParamByIndex)(HANDLE, DWORD, LPCWSTR *, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpGetUIParamByIndex)(HANDLE, DWORD, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpSetDynamicParameter)(HANDLE, DWORD, LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *fn_WerpGetDynamicParameter)(HANDLE, DWORD, LPCWSTR *, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpAddFile)(HANDLE, LPCWSTR, int32_t, DWORD, LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *fn_WerpGetNumFiles)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetFileByIndex)(
    HANDLE, DWORD, DWORD *, DWORD *, LPCWSTR *, LPCWSTR *, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpGetFilePathByIndex)(HANDLE, DWORD, LPCWSTR *);

#define HR_OK              ((HRESULT)0x00000000L)
#define HR_FAIL            ((HRESULT)0x80004005L)
#define HR_INVALIDARG      ((HRESULT)0x80070057L)
#define HR_FILE_NOT_FOUND  ((HRESULT)0x80070002L)
#define HR_NOT_FOUND       ((HRESULT)0x80070490L)
#define HR_DISP_BADINDEX   ((HRESULT)0x8002000BL)
#define HR_XML_BADCHAR     ((HRESULT)0xC00CEE2BL)

#define WER_REP_APP_CRASH  2u
#define WER_FILE_HEAPDUMP  3u
#define WER_FILE_OTHER     5u
#define WER_UI_HDR         1u
#define WER_INFO_V1_SIZE   0x898u
#define WER_INFO_V2_SIZE   0x8A0u
#define WER_INFO_V3_SIZE   0x9A0u
#define WER_INFO_V4_SIZE   0x9C0u
#define WER_INFO_V5_SIZE   0x9C8u
#define WER_FLAG_BIT16     0x00010000u
#define WER_FLAG_SKIP_A    0x00100000u

int main(void) {
    CHECK(sizeof(WER_REPORT_INFO_LOCAL) == WER_INFO_V2_SIZE);

    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE wer = LoadLibraryA("wer.dll");
    CHECK(k32 != NULL && wer != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(wer));

    fn_WerReportCreate pWerReportCreate =
        (fn_WerReportCreate)(void *)GetProcAddress(wer, "WerReportCreate");
    fn_WerReportSetParameter pWerReportSetParameter =
        (fn_WerReportSetParameter)(void *)GetProcAddress(wer, "WerReportSetParameter");
    fn_WerReportAddFile pWerReportAddFile =
        (fn_WerReportAddFile)(void *)GetProcAddress(wer, "WerReportAddFile");
    fn_WerReportSetUIOption pWerReportSetUIOption =
        (fn_WerReportSetUIOption)(void *)GetProcAddress(wer, "WerReportSetUIOption");
    fn_WerReportCloseHandle pWerReportCloseHandle =
        (fn_WerReportCloseHandle)(void *)GetProcAddress(wer, "WerReportCloseHandle");

    fn_WerpGetEventType pWerpGetEventType =
        (fn_WerpGetEventType)(void *)GetProcAddress(wer, "WerpGetEventType");
    fn_WerpSetEventName pWerpSetEventName =
        (fn_WerpSetEventName)(void *)GetProcAddress(wer, "WerpSetEventName");
    fn_WerpGetReportType pWerpGetReportType =
        (fn_WerpGetReportType)(void *)GetProcAddress(wer, "WerpGetReportType");
    fn_WerpGetReportFlags pWerpGetReportFlags =
        (fn_WerpGetReportFlags)(void *)GetProcAddress(wer, "WerpGetReportFlags");
    fn_WerpSetReportFlags pWerpSetReportFlags =
        (fn_WerpSetReportFlags)(void *)GetProcAddress(wer, "WerpSetReportFlags");
    fn_WerpGetReportInformation pWerpGetReportInformation =
        (fn_WerpGetReportInformation)(void *)GetProcAddress(wer, "WerpGetReportInformation");
    fn_WerpSetReportInformation pWerpSetReportInformation =
        (fn_WerpSetReportInformation)(void *)GetProcAddress(wer, "WerpSetReportInformation");
    fn_WerpGetReportTime pWerpGetReportTime =
        (fn_WerpGetReportTime)(void *)GetProcAddress(wer, "WerpGetReportTime");
    fn_WerpSetReportTime pWerpSetReportTime =
        (fn_WerpSetReportTime)(void *)GetProcAddress(wer, "WerpSetReportTime");
    fn_WerpGetNumSigParams pWerpGetNumSigParams =
        (fn_WerpGetNumSigParams)(void *)GetProcAddress(wer, "WerpGetNumSigParams");
    fn_WerpGetSigParamByIndex pWerpGetSigParamByIndex =
        (fn_WerpGetSigParamByIndex)(void *)GetProcAddress(wer, "WerpGetSigParamByIndex");
    fn_WerpGetUIParamByIndex pWerpGetUIParamByIndex =
        (fn_WerpGetUIParamByIndex)(void *)GetProcAddress(wer, "WerpGetUIParamByIndex");
    fn_WerpSetDynamicParameter pWerpSetDynamicParameter =
        (fn_WerpSetDynamicParameter)(void *)GetProcAddress(wer, "WerpSetDynamicParameter");
    fn_WerpGetDynamicParameter pWerpGetDynamicParameter =
        (fn_WerpGetDynamicParameter)(void *)GetProcAddress(wer, "WerpGetDynamicParameter");
    fn_WerpAddFile pWerpAddFile =
        (fn_WerpAddFile)(void *)GetProcAddress(wer, "WerpAddFile");
    fn_WerpGetNumFiles pWerpGetNumFiles =
        (fn_WerpGetNumFiles)(void *)GetProcAddress(wer, "WerpGetNumFiles");
    fn_WerpGetFileByIndex pWerpGetFileByIndex =
        (fn_WerpGetFileByIndex)(void *)GetProcAddress(wer, "WerpGetFileByIndex");
    fn_WerpGetFilePathByIndex pWerpGetFilePathByIndex =
        (fn_WerpGetFilePathByIndex)(void *)GetProcAddress(wer, "WerpGetFilePathByIndex");

    CHECK(pWerReportCreate && pWerReportSetParameter && pWerReportAddFile);
    CHECK(pWerReportSetUIOption && pWerReportCloseHandle);
    CHECK(pWerpGetEventType && pWerpSetEventName && pWerpGetReportType);
    CHECK(pWerpGetReportFlags && pWerpSetReportFlags);
    CHECK(pWerpGetReportInformation && pWerpSetReportInformation);
    CHECK(pWerpGetReportTime && pWerpSetReportTime);
    CHECK(pWerpGetNumSigParams && pWerpGetSigParamByIndex && pWerpGetUIParamByIndex);
    CHECK(pWerpSetDynamicParameter && pWerpGetDynamicParameter);
    CHECK(pWerpAddFile && pWerpGetNumFiles && pWerpGetFileByIndex && pWerpGetFilePathByIndex);

    /* Create guest-local report seeded with WER_REPORT_INFORMATION. */
    WER_REPORT_INFO_LOCAL seed;
    memset(&seed, 0, sizeof(seed));
    seed.dwSize = sizeof(seed);
    wcscpy(seed.wzApplicationName, L"GuestApp");
    wcscpy(seed.wzFriendlyEventName, L"InitialCrash");

    HANDLE h = NULL;
    CHECK(pWerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, &seed, &h) == HR_OK);
    CHECK(h != NULL);

    /* 1. Event type, WerpSetEventName trimming, XML char & length checks, unaligned IO. */
    {
        BYTE ptr_raw[sizeof(LPCWSTR) + 2];
        memset(ptr_raw, 0xA5, sizeof(ptr_raw));
        CHECK(pWerpGetEventType(h, (LPCWSTR *)(void *)(ptr_raw + 1)) == HR_OK);
        LPCWSTR ev = NULL;
        memcpy(&ev, ptr_raw + 1, sizeof(ev));
        CHECK(ev != NULL && wcscmp(ev, L"APPCRASH") == 0);
        CHECK(ptr_raw[0] == 0xA5 && ptr_raw[1 + sizeof(LPCWSTR)] == 0xA5);

        const WCHAR padded[] = L" \tGuestEvent\r\n";
        BYTE name_raw[sizeof(padded) + 2];
        memset(name_raw, 0x5A, sizeof(name_raw));
        memcpy(name_raw + 1, padded, sizeof(padded));
        CHECK(pWerpSetEventName(h, (LPCWSTR)(const void *)(name_raw + 1)) == HR_OK);
        CHECK(pWerpGetEventType(h, &ev) == HR_OK);
        CHECK(ev != NULL && wcscmp(ev, L"GuestEvent") == 0);

        WCHAR long65[66];
        for (int i = 0; i < 65; ++i) long65[i] = L'Q';
        long65[65] = 0;
        WCHAR bad_ctrl[4] = { L'A', 0x0001, L'B', 0 };
        WCHAR bad_fffe[3] = { L'A', 0xFFFE, 0 };
        CHECK(pWerpSetEventName(h, NULL) == HR_INVALIDARG);
        CHECK(pWerpSetEventName(h, L"") == HR_INVALIDARG);
        CHECK(pWerpSetEventName(h, L" \t\r\n") == HR_INVALIDARG);
        CHECK(pWerpSetEventName(h, long65) == HR_INVALIDARG);
        CHECK(pWerpSetEventName(h, bad_ctrl) == HR_XML_BADCHAR);
        CHECK(pWerpSetEventName(h, bad_fffe) == HR_XML_BADCHAR);
        CHECK(pWerpGetEventType(h, &ev) == HR_OK && wcscmp(ev, L"GuestEvent") == 0);
    }

    /* 2. Report type, report flags, and write-once report time (unaligned). */
    {
        BYTE dw_raw[sizeof(DWORD) + 2];
        memset(dw_raw, 0xCC, sizeof(dw_raw));
        CHECK(pWerpGetReportType(h, (DWORD *)(void *)(dw_raw + 1)) == HR_OK);
        DWORD rtype = 0;
        memcpy(&rtype, dw_raw + 1, sizeof(rtype));
        CHECK(rtype == WER_REP_APP_CRASH);

        DWORD flags = 0xDEADBEEFu;
        CHECK(pWerpGetReportFlags(h, &flags) == HR_OK && flags == 0);
        CHECK(pWerpSetReportFlags(h, 0x00A51234u) == HR_OK);
        CHECK(pWerpGetReportFlags(h, (DWORD *)(void *)(dw_raw + 1)) == HR_OK);
        memcpy(&flags, dw_raw + 1, sizeof(flags));
        CHECK(flags == 0x00A51234u);

        BYTE ft_raw[sizeof(FILETIME) + 2];
        memset(ft_raw, 0x33, sizeof(ft_raw));
        CHECK(pWerpGetReportTime(h, (FILETIME *)(void *)(ft_raw + 1)) == HR_OK);
        FILETIME got_ft;
        memcpy(&got_ft, ft_raw + 1, sizeof(got_ft));
        CHECK(got_ft.dwLowDateTime == 0 && got_ft.dwHighDateTime == 0);

        FILETIME t1 = { 0x11223344u, 0x01DB5566u };
        FILETIME t2 = { 0x99887766u, 0x01DB7788u };
        memcpy(ft_raw + 1, &t1, sizeof(t1));
        CHECK(pWerpSetReportTime(h, (const FILETIME *)(const void *)(ft_raw + 1)) == HR_OK);
        CHECK(pWerpSetReportTime(h, &t2) == HR_OK);
        CHECK(pWerpGetReportTime(h, &got_ft) == HR_OK);
        CHECK(got_ft.dwLowDateTime == t1.dwLowDateTime && got_ft.dwHighDateTime == t1.dwHighDateTime);
    }

    /* 3. Report information (V1..V5 accepted, stable 8-byte aligned pointer, NUL clamp). */
    {
        WER_REPORT_INFO_LOCAL *p1 = NULL;
        WER_REPORT_INFO_LOCAL *p2 = NULL;
        CHECK(pWerpGetReportInformation(h, &p1) == HR_OK && p1 != NULL);
        CHECK(((uintptr_t)p1 & 7u) == 0);
        CHECK(p1->dwSize == WER_INFO_V5_SIZE);
        CHECK(wcscmp(p1->wzApplicationName, L"GuestApp") == 0);
        CHECK(wcscmp(p1->wzFriendlyEventName, L"InitialCrash") == 0);

        BYTE bad_info[WER_INFO_V2_SIZE];
        memset(bad_info, 0, sizeof(bad_info));
        DWORD bad_sz = 64u;
        memcpy(bad_info, &bad_sz, sizeof(bad_sz));
        CHECK(pWerpSetReportInformation(h, bad_info) == HR_INVALIDARG);
        CHECK(pWerpSetReportInformation(h, NULL) == HR_INVALIDARG);

        WER_REPORT_INFO_LOCAL v2;
        memset(&v2, 0, sizeof(v2));
        v2.dwSize = WER_INFO_V2_SIZE;
        wcscpy(v2.wzDescription, L"Updated guest report info");
        for (int i = 0; i < 128; ++i) v2.wzApplicationName[i] = L'M';

        BYTE unaligned_v2[WER_INFO_V2_SIZE + 2];
        memset(unaligned_v2, 0x77, sizeof(unaligned_v2));
        memcpy(unaligned_v2 + 1, &v2, WER_INFO_V2_SIZE);
        CHECK(pWerpSetReportInformation(h, unaligned_v2 + 1) == HR_OK);

        CHECK(pWerpGetReportInformation(h, &p2) == HR_OK);
        CHECK(p2 == p1 && p2->dwSize == WER_INFO_V5_SIZE);
        CHECK(wcscmp(p2->wzDescription, L"Updated guest report info") == 0);
        CHECK(p2->wzApplicationName[127] == 0 && wcslen(p2->wzApplicationName) == 127);

        static BYTE ver_buf[WER_INFO_V5_SIZE];
        const DWORD valid_sizes[4] = {
            WER_INFO_V1_SIZE, WER_INFO_V3_SIZE, WER_INFO_V4_SIZE, WER_INFO_V5_SIZE
        };
        for (int i = 0; i < 4; ++i) {
            memset(ver_buf, 0, sizeof(ver_buf));
            memcpy(ver_buf, &valid_sizes[i], sizeof(DWORD));
            CHECK(pWerpSetReportInformation(h, ver_buf) == HR_OK);
            CHECK(pWerpGetReportInformation(h, &p2) == HR_OK && p2->dwSize == WER_INFO_V5_SIZE);
        }
    }

    /* 4. Signature, UI, and dynamic parameters. */
    {
        CHECK(pWerReportSetParameter(h, 0, NULL, L"demo.exe") == HR_OK);
        CHECK(pWerReportSetParameter(h, 1, L"ModName", L"engine.dll") == HR_OK);
        CHECK(pWerReportSetParameter(h, 3, NULL, L"after_gap") == HR_OK);

        DWORD sig_cnt = 99u;
        CHECK(pWerpGetNumSigParams(h, &sig_cnt) == HR_OK && sig_cnt == 2u);

        LPCWSTR val = NULL, name = NULL;
        CHECK(pWerpGetSigParamByIndex(h, 0, &val, &name) == HR_OK);
        CHECK(val && name && wcscmp(val, L"demo.exe") == 0 && wcscmp(name, L"P1") == 0);

        val = NULL;
        CHECK(pWerpGetSigParamByIndex(h, 1, &val, NULL) == HR_OK);
        CHECK(val && wcscmp(val, L"engine.dll") == 0);

        CHECK(pWerpGetSigParamByIndex(h, 2, &val, &name) == HR_FAIL);
        CHECK(val == NULL && name == NULL);

        val = L"sentinel";
        name = L"sentinel";
        CHECK(pWerpGetSigParamByIndex(h, 10, &val, &name) == HR_INVALIDARG);
        CHECK(val == NULL && name == NULL);
        CHECK(pWerpGetSigParamByIndex(h, 0, NULL, &name) == HR_INVALIDARG);

        CHECK(pWerReportSetUIOption(h, WER_UI_HDR, L"Guest Header") == HR_OK);
        LPCWSTR ui = NULL;
        CHECK(pWerpGetUIParamByIndex(h, WER_UI_HDR, &ui) == HR_OK);
        CHECK(ui && wcscmp(ui, L"Guest Header") == 0);
        CHECK(pWerpGetUIParamByIndex(h, 2, &ui) == HR_NOT_FOUND && ui == NULL);
        CHECK(pWerpGetUIParamByIndex(h, 0, &ui) == HR_INVALIDARG);
        CHECK(pWerpGetUIParamByIndex(h, 11, &ui) == HR_INVALIDARG);

        WCHAR long_dyn[141];
        for (int i = 0; i < 140; ++i) long_dyn[i] = L'D';
        long_dyn[140] = 0;
        CHECK(pWerpSetDynamicParameter(h, 32, L"k", L"v") == HR_INVALIDARG);
        CHECK(pWerpSetDynamicParameter(h, 0, long_dyn, L"DynVal0") == HR_OK);
        CHECK(pWerpSetDynamicParameter(h, 31, L"LastKey", L"LastVal") == HR_OK);

        LPCWSTR dn = L"s", dv = L"s";
        CHECK(pWerpGetDynamicParameter(h, 0, &dn, &dv) == HR_NOT_FOUND);
        CHECK(dn == NULL && dv == NULL);
        CHECK(pWerpGetDynamicParameter(h, 22, &dn, &dv) == HR_OK);
        CHECK(dn && dv && wcslen(dn) == 128 && wcscmp(dv, L"DynVal0") == 0);
        CHECK(pWerpGetDynamicParameter(h, 53, &dn, &dv) == HR_OK);
        CHECK(dn && dv && wcscmp(dn, L"LastKey") == 0 && wcscmp(dv, L"LastVal") == 0);
        CHECK(pWerpGetDynamicParameter(h, 54, &dn, &dv) == HR_INVALIDARG);
    }

    /* 5. Guest-local files: WerReportAddFile interop, WerpAddFile, GetNumFiles, GetFileByIndex, GetFilePathByIndex. */
    {
        CHECK(pWerReportAddFile(h, L"C:\\Temp\\public_entry.log", WER_FILE_OTHER, 0x0002u) == HR_OK);
        CHECK(pWerpAddFile(h, L"C:\\Temp\\missing_wer_guest.bin", WER_FILE_OTHER, 0, NULL, NULL)
              == HR_FILE_NOT_FOUND);
        CHECK(pWerpAddFile(h, L"C:\\Temp\\missing_wer_guest.bin", WER_FILE_OTHER,
                           WER_FLAG_SKIP_A | 0x2u, NULL, L"bundle.cab") == HR_OK);

        WCHAR tmp_dir[MAX_PATH];
        DWORD tlen = GetTempPathW(MAX_PATH, tmp_dir);
        CHECK(tlen > 0 && tlen < MAX_PATH - 32);
        WCHAR tmp_file[MAX_PATH];
        wcscpy(tmp_file, tmp_dir);
        wcscat(tmp_file, L"wer_retail_guest.dmp");
        HANDLE fh = CreateFileW(tmp_file, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                                FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(fh != INVALID_HANDLE_VALUE);
        CHECK(CloseHandle(fh));

        CHECK(SetEnvironmentVariableW(L"WER_GUEST_DIR", tmp_dir));
        CHECK(pWerpAddFile(h, L"%WER_GUEST_DIR%wer_retail_guest.dmp", WER_FILE_HEAPDUMP,
                           0x0001u, L"guest_heap.dmp", NULL) == HR_OK);

        DWORD nfiles = 0;
        CHECK(pWerpGetNumFiles(h, &nfiles) == HR_OK && nfiles == 3u);

        DWORD ftype = 0, fflags = 0;
        LPCWSTR fdisp = NULL, fpath = NULL, fcab = NULL;
        CHECK(pWerpGetFileByIndex(h, 0, &ftype, &fflags, &fdisp, &fpath, &fcab) == HR_OK);
        CHECK(ftype == WER_FILE_OTHER && fflags == 0x0002u);
        CHECK(fdisp && wcscmp(fdisp, L"public_entry.log") == 0);
        CHECK(fpath && wcscmp(fpath, L"C:\\Temp\\public_entry.log") == 0);
        CHECK(fcab && wcscmp(fcab, L"") == 0);

        CHECK(pWerpGetFileByIndex(h, 1, &ftype, &fflags, &fdisp, &fpath, &fcab) == HR_OK);
        CHECK(ftype == WER_FILE_OTHER && fflags == (WER_FLAG_SKIP_A | WER_FLAG_BIT16 | 0x2u));
        CHECK(fdisp && wcscmp(fdisp, L"missing_wer_guest.bin") == 0);
        CHECK(fcab && wcscmp(fcab, L"bundle.cab") == 0);

        CHECK(pWerpGetFileByIndex(h, 2, &ftype, &fflags, &fdisp, &fpath, &fcab) == HR_OK);
        CHECK(ftype == WER_FILE_HEAPDUMP && fflags == 0x0001u);
        CHECK(fdisp && wcscmp(fdisp, L"guest_heap.dmp") == 0);
        CHECK(fpath && wcsstr(fpath, L"wer_retail_guest.dmp") != NULL);
        CHECK(fcab && wcscmp(fcab, L"") == 0);

        /* Optional NULL outputs and WerpGetFilePathByIndex. */
        CHECK(pWerpGetFileByIndex(h, 2, NULL, NULL, NULL, NULL, NULL) == HR_OK);
        LPCWSTR path_only = NULL;
        CHECK(pWerpGetFilePathByIndex(h, 2, &path_only) == HR_OK);
        CHECK(path_only && wcscmp(path_only, fpath) == 0);

        /* Bounds & invalid arguments. */
        CHECK(pWerpGetFileByIndex(h, 3, &ftype, NULL, NULL, NULL, NULL) == HR_DISP_BADINDEX);
        CHECK(pWerpGetFilePathByIndex(h, 3, &path_only) == HR_DISP_BADINDEX);
        CHECK(pWerpAddFile(h, tmp_file, 11, 0, NULL, NULL) == HR_INVALIDARG);

        SetEnvironmentVariableW(L"WER_GUEST_DIR", NULL);
        CHECK(DeleteFileW(tmp_file));
    }

    /* 6. Close handle and verify closed/NULL handle rejection across all exports. */
    CHECK(pWerReportCloseHandle(h) == HR_OK);
    {
        LPCWSTR s = NULL, s2 = NULL;
        DWORD d = 0;
        FILETIME ft = { 1, 1 };
        WER_REPORT_INFO_LOCAL *pi = NULL;
        CHECK(pWerpGetEventType(h, &s) == HR_INVALIDARG);
        CHECK(pWerpSetEventName(h, L"X") == HR_INVALIDARG);
        CHECK(pWerpGetReportType(h, &d) == HR_INVALIDARG);
        CHECK(pWerpGetReportFlags(h, &d) == HR_INVALIDARG);
        CHECK(pWerpSetReportFlags(h, 1) == HR_INVALIDARG);
        CHECK(pWerpGetReportInformation(h, &pi) == HR_INVALIDARG);
        CHECK(pWerpSetReportInformation(h, &seed) == HR_INVALIDARG);
        CHECK(pWerpGetReportTime(h, &ft) == HR_INVALIDARG);
        CHECK(pWerpSetReportTime(h, &ft) == HR_INVALIDARG);
        CHECK(pWerpGetNumSigParams(h, &d) == HR_INVALIDARG);
        CHECK(pWerpGetSigParamByIndex(h, 0, &s, &s2) == HR_INVALIDARG);
        CHECK(pWerpGetUIParamByIndex(h, 1, &s) == HR_INVALIDARG);
        CHECK(pWerpSetDynamicParameter(h, 0, L"k", L"v") == HR_INVALIDARG);
        CHECK(pWerpGetDynamicParameter(h, 22, &s, &s2) == HR_INVALIDARG);
        CHECK(pWerpAddFile(h, L"C:\\Temp\\x.txt", WER_FILE_OTHER, WER_FLAG_SKIP_A, NULL, NULL)
              == HR_INVALIDARG);
        CHECK(pWerpGetNumFiles(h, &d) == HR_INVALIDARG);
        CHECK(pWerpGetFileByIndex(h, 0, &d, NULL, NULL, NULL, NULL) == HR_INVALIDARG);
        CHECK(pWerpGetFilePathByIndex(h, 0, &s) == HR_INVALIDARG);
    }

    CHECK(FreeLibrary(wer));
    puts("PASS zero_wer_retail");
    return 0;
}
