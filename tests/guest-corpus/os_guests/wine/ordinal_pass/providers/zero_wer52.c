// Dynamic Win64 guest test for verified guest-local wer.dll report metadata,
// string handles, cancellation, registered-data attachment, upload token,
// and file extraction exports:
//   WerpGetReportFinalConsent, WerpGetUploadTime, WerpGetResponseId,
//   WerpGetBucketId, WerpGetWerStringData, WerpDestroyWerString,
//   WerpReportCancel, WerpCancelUpload,
//   WerpAddMemoryBlock, WerpAddRegisteredDataToReport,
//   WerpExtractReportFiles, WerpSetReportUploadContextToken.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>
#include <wchar.h>

typedef HRESULT (WINAPI *fn_WerReportCreate)(LPCWSTR, DWORD, const void *, HANDLE *);
typedef HRESULT (WINAPI *fn_WerReportAddFile)(HANDLE, LPCWSTR, DWORD, DWORD);
typedef HRESULT (WINAPI *fn_WerReportCloseHandle)(HANDLE);
typedef HRESULT (WINAPI *fn_WerRegisterFile)(LPCWSTR, DWORD, DWORD);
typedef HRESULT (WINAPI *fn_WerUnregisterFile)(LPCWSTR);
typedef HRESULT (WINAPI *fn_WerRegisterMemoryBlock)(LPVOID, DWORD);
typedef HRESULT (WINAPI *fn_WerUnregisterMemoryBlock)(LPVOID);
typedef HRESULT (WINAPI *fn_WerRegisterExcludedMemoryBlock)(const void *, DWORD);
typedef HRESULT (WINAPI *fn_WerUnregisterExcludedMemoryBlock)(const void *);

typedef HRESULT (WINAPI *fn_WerpAddFile)(HANDLE, LPCWSTR, int32_t, DWORD, LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *fn_WerpGetNumFiles)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetFileByIndex)(
    HANDLE, DWORD, DWORD *, DWORD *, LPCWSTR *, LPCWSTR *, LPCWSTR *);

typedef HRESULT (WINAPI *fn_WerpGetReportFinalConsent)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetUploadTime)(HANDLE, FILETIME *);
typedef HRESULT (WINAPI *fn_WerpGetResponseId)(HANDLE, DWORD *, BOOL *);
typedef HRESULT (WINAPI *fn_WerpGetBucketId)(HANDLE, HANDLE *);
typedef LPCWSTR (WINAPI *fn_WerpGetWerStringData)(HANDLE);
typedef void    (WINAPI *fn_WerpDestroyWerString)(HANDLE *);

typedef HRESULT (WINAPI *fn_WerpReportCancel)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpCancelUpload)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpAddMemoryBlock)(HANDLE, DWORD, LPVOID, DWORD, DWORD);
typedef HRESULT (WINAPI *fn_WerpAddRegisteredDataToReport)(HANDLE, HANDLE);
typedef HRESULT (WINAPI *fn_WerpExtractReportFiles)(HANDLE, LPCWSTR, HANDLE);
typedef HRESULT (WINAPI *fn_WerpSetReportUploadContextToken)(HANDLE, HANDLE);
typedef BOOL    (WINAPI *fn_OpenProcessToken)(HANDLE, DWORD, HANDLE *);

#define HR_OK              ((HRESULT)0x00000000L)
#define HR_ABORT           ((HRESULT)0x80004004L)
#define HR_FAIL            ((HRESULT)0x80004005L)
#define HR_INVALID_HANDLE  ((HRESULT)0x80070006L)
#define HR_INVALIDARG      ((HRESULT)0x80070057L)
#define HR_NOT_FOUND       ((HRESULT)0x80070490L)

#define WER_REP_APP_CRASH      2u
#define WER_CONSENT_NOT_ASKED  1u
#define WER_FILE_USER_DOC      4u
#define WER_FILE_OTHER         5u
#define WER_REG_FILE_USER_DOC  1u
#define WER_REG_FILE_OTHER     2u
#define WER_FLAG_SKIP_EXTRACT  0x08000000u

static int write_guest_file(LPCWSTR path, const char *text) {
    HANDLE fh = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                            FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    DWORD len = (DWORD)strlen(text);
    DWORD written = 0;
    BOOL ok = WriteFile(fh, text, len, &written, NULL) && written == len;
    if (!CloseHandle(fh)) ok = FALSE;
    return ok ? 1 : 0;
}

static int check_guest_file_text(LPCWSTR path, const char *expected) {
    HANDLE fh = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING,
                            FILE_ATTRIBUTE_NORMAL, NULL);
    if (fh == INVALID_HANDLE_VALUE) return 0;
    char buf[128];
    DWORD read = 0;
    BOOL ok = ReadFile(fh, buf, (DWORD)(sizeof(buf) - 1), &read, NULL);
    if (!CloseHandle(fh)) ok = FALSE;
    if (!ok) return 0;
    buf[read] = '\0';
    return strcmp(buf, expected) == 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE wer = LoadLibraryA("wer.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(k32 != NULL && wer != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(wer));

    fn_WerReportCreate pWerReportCreate =
        (fn_WerReportCreate)(void *)GetProcAddress(wer, "WerReportCreate");
    fn_WerReportAddFile pWerReportAddFile =
        (fn_WerReportAddFile)(void *)GetProcAddress(wer, "WerReportAddFile");
    fn_WerReportCloseHandle pWerReportCloseHandle =
        (fn_WerReportCloseHandle)(void *)GetProcAddress(wer, "WerReportCloseHandle");
    fn_WerRegisterFile pWerRegisterFile =
        (fn_WerRegisterFile)(void *)GetProcAddress(wer, "WerRegisterFile");
    fn_WerUnregisterFile pWerUnregisterFile =
        (fn_WerUnregisterFile)(void *)GetProcAddress(wer, "WerUnregisterFile");
    fn_WerRegisterMemoryBlock pWerRegisterMemoryBlock =
        (fn_WerRegisterMemoryBlock)(void *)GetProcAddress(wer, "WerRegisterMemoryBlock");
    fn_WerUnregisterMemoryBlock pWerUnregisterMemoryBlock =
        (fn_WerUnregisterMemoryBlock)(void *)GetProcAddress(wer, "WerUnregisterMemoryBlock");
    fn_WerRegisterExcludedMemoryBlock pWerRegisterExcludedMemoryBlock =
        (fn_WerRegisterExcludedMemoryBlock)(void *)GetProcAddress(
            wer, "WerRegisterExcludedMemoryBlock");
    fn_WerUnregisterExcludedMemoryBlock pWerUnregisterExcludedMemoryBlock =
        (fn_WerUnregisterExcludedMemoryBlock)(void *)GetProcAddress(
            wer, "WerUnregisterExcludedMemoryBlock");

    fn_WerpAddFile pWerpAddFile =
        (fn_WerpAddFile)(void *)GetProcAddress(wer, "WerpAddFile");
    fn_WerpGetNumFiles pWerpGetNumFiles =
        (fn_WerpGetNumFiles)(void *)GetProcAddress(wer, "WerpGetNumFiles");
    fn_WerpGetFileByIndex pWerpGetFileByIndex =
        (fn_WerpGetFileByIndex)(void *)GetProcAddress(wer, "WerpGetFileByIndex");

    fn_WerpGetReportFinalConsent pWerpGetReportFinalConsent =
        (fn_WerpGetReportFinalConsent)(void *)GetProcAddress(wer, "WerpGetReportFinalConsent");
    fn_WerpGetUploadTime pWerpGetUploadTime =
        (fn_WerpGetUploadTime)(void *)GetProcAddress(wer, "WerpGetUploadTime");
    fn_WerpGetResponseId pWerpGetResponseId =
        (fn_WerpGetResponseId)(void *)GetProcAddress(wer, "WerpGetResponseId");
    fn_WerpGetBucketId pWerpGetBucketId =
        (fn_WerpGetBucketId)(void *)GetProcAddress(wer, "WerpGetBucketId");
    fn_WerpGetWerStringData pWerpGetWerStringData =
        (fn_WerpGetWerStringData)(void *)GetProcAddress(wer, "WerpGetWerStringData");
    fn_WerpDestroyWerString pWerpDestroyWerString =
        (fn_WerpDestroyWerString)(void *)GetProcAddress(wer, "WerpDestroyWerString");
    fn_WerpReportCancel pWerpReportCancel =
        (fn_WerpReportCancel)(void *)GetProcAddress(wer, "WerpReportCancel");
    fn_WerpCancelUpload pWerpCancelUpload =
        (fn_WerpCancelUpload)(void *)GetProcAddress(wer, "WerpCancelUpload");
    fn_WerpAddMemoryBlock pWerpAddMemoryBlock =
        (fn_WerpAddMemoryBlock)(void *)GetProcAddress(wer, "WerpAddMemoryBlock");
    fn_WerpAddRegisteredDataToReport pWerpAddRegisteredDataToReport =
        (fn_WerpAddRegisteredDataToReport)(void *)GetProcAddress(
            wer, "WerpAddRegisteredDataToReport");
    fn_WerpExtractReportFiles pWerpExtractReportFiles =
        (fn_WerpExtractReportFiles)(void *)GetProcAddress(wer, "WerpExtractReportFiles");
    fn_WerpSetReportUploadContextToken pWerpSetReportUploadContextToken =
        (fn_WerpSetReportUploadContextToken)(void *)GetProcAddress(
            wer, "WerpSetReportUploadContextToken");
    fn_OpenProcessToken pOpenProcessToken =
        (fn_OpenProcessToken)(void *)GetProcAddress(adv, "OpenProcessToken");

    CHECK(pWerReportCreate && pWerReportAddFile && pWerReportCloseHandle);
    CHECK(pWerRegisterFile && pWerUnregisterFile);
    CHECK(pWerRegisterMemoryBlock && pWerUnregisterMemoryBlock);
    CHECK(pWerRegisterExcludedMemoryBlock && pWerUnregisterExcludedMemoryBlock);
    CHECK(pWerpAddFile && pWerpGetNumFiles && pWerpGetFileByIndex);
    CHECK(pWerpGetReportFinalConsent && pWerpGetUploadTime && pWerpGetResponseId);
    CHECK(pWerpGetBucketId && pWerpGetWerStringData && pWerpDestroyWerString);
    CHECK(pWerpReportCancel && pWerpCancelUpload);
    CHECK(pWerpAddMemoryBlock && pWerpAddRegisteredDataToReport);
    CHECK(pWerpExtractReportFiles && pWerpSetReportUploadContextToken);
    CHECK(pOpenProcessToken != NULL);

    HANDLE h = NULL;
    CHECK(pWerReportCreate(L"APPCRASH", WER_REP_APP_CRASH, NULL, &h) == HR_OK);
    CHECK(h != NULL);

    /* 1. Final consent, upload time, and response ID with unaligned outputs. */
    {
        BYTE dw_raw[sizeof(DWORD) + 2];
        memset(dw_raw, 0xA5, sizeof(dw_raw));
        CHECK(pWerpGetReportFinalConsent(h, (DWORD *)(void *)(dw_raw + 1)) == HR_OK);
        DWORD consent = 0;
        memcpy(&consent, dw_raw + 1, sizeof(consent));
        CHECK(consent == WER_CONSENT_NOT_ASKED);
        CHECK(dw_raw[0] == 0xA5 && dw_raw[1 + sizeof(DWORD)] == 0xA5);
        CHECK(pWerpGetReportFinalConsent(h, NULL) == HR_INVALIDARG);

        BYTE ft_raw[sizeof(FILETIME) + 2];
        memset(ft_raw, 0x5A, sizeof(ft_raw));
        CHECK(pWerpGetUploadTime(h, (FILETIME *)(void *)(ft_raw + 1)) == HR_OK);
        FILETIME ft;
        memcpy(&ft, ft_raw + 1, sizeof(ft));
        CHECK(ft.dwLowDateTime == 0 && ft.dwHighDateTime == 0);
        CHECK(ft_raw[0] == 0x5A && ft_raw[1 + sizeof(FILETIME)] == 0x5A);
        CHECK(pWerpGetUploadTime(h, NULL) == HR_INVALIDARG);

        BYTE b_raw[sizeof(BOOL) + 2];
        memset(dw_raw, 0xCC, sizeof(dw_raw));
        memset(b_raw, 0x33, sizeof(b_raw));
        CHECK(pWerpGetResponseId(h, (DWORD *)(void *)(dw_raw + 1),
                                 (BOOL *)(void *)(b_raw + 1)) == HR_OK);
        DWORD rid = 0xDEADBEEFu;
        BOOL valid = FALSE;
        memcpy(&rid, dw_raw + 1, sizeof(rid));
        memcpy(&valid, b_raw + 1, sizeof(valid));
        CHECK(rid == 0 && valid == TRUE);
        CHECK(dw_raw[0] == 0xCC && dw_raw[1 + sizeof(DWORD)] == 0xCC);
        CHECK(b_raw[0] == 0x33 && b_raw[1 + sizeof(BOOL)] == 0x33);

        rid = 0x7777u;
        CHECK(pWerpGetResponseId(h, &rid, NULL) == HR_OK && rid == 0);
        CHECK(pWerpGetResponseId(h, NULL, &valid) == HR_INVALIDARG);
    }

    /* 2. WER_STRING lifecycle via WerpGetBucketId / WerpGetWerStringData / WerpDestroyWerString. */
    {
        BYTE ws_raw[sizeof(HANDLE) + 2];
        memset(ws_raw, 0x77, sizeof(ws_raw));
        HANDLE zero_h = NULL;
        memcpy(ws_raw + 1, &zero_h, sizeof(zero_h));

        CHECK(pWerpGetBucketId(NULL, (HANDLE *)(void *)(ws_raw + 1)) == HR_INVALIDARG);
        CHECK(pWerpGetBucketId(h, NULL) == HR_INVALIDARG);
        CHECK(pWerpGetBucketId((HANDLE)(uintptr_t)0x1234, (HANDLE *)(void *)(ws_raw + 1))
              == HR_FAIL);

        CHECK(pWerpGetBucketId(h, (HANDLE *)(void *)(ws_raw + 1)) == HR_OK);
        CHECK(ws_raw[0] == 0x77 && ws_raw[1 + sizeof(HANDLE)] == 0x77);
        HANDLE ws1 = NULL;
        memcpy(&ws1, ws_raw + 1, sizeof(ws1));
        CHECK(ws1 != NULL);

        LPCWSTR s1 = pWerpGetWerStringData(ws1);
        CHECK(s1 != NULL && wcscmp(s1, L"") == 0);
        /* Layout check: offset 0 of WER_STRING stores the wide string pointer. */
        LPCWSTR direct_ptr = NULL;
        memcpy(&direct_ptr, ws1, sizeof(direct_ptr));
        CHECK(direct_ptr == s1);

        /* Reusing an existing live WER_STRING handle preserves the handle identity. */
        CHECK(pWerpGetBucketId(h, (HANDLE *)(void *)(ws_raw + 1)) == HR_OK);
        HANDLE ws2 = NULL;
        memcpy(&ws2, ws_raw + 1, sizeof(ws2));
        CHECK(ws2 == ws1);

        /* Destroy zeroes the handle slot and invalidates WerpGetWerStringData. */
        pWerpDestroyWerString((HANDLE *)(void *)(ws_raw + 1));
        HANDLE ws_after = (HANDLE)(uintptr_t)0x1;
        memcpy(&ws_after, ws_raw + 1, sizeof(ws_after));
        CHECK(ws_after == NULL);
        CHECK(pWerpGetWerStringData(ws1) == NULL);
        CHECK(pWerpGetWerStringData(NULL) == NULL);
        pWerpDestroyWerString((HANDLE *)(void *)(ws_raw + 1));
        pWerpDestroyWerString(NULL);
    }

    /* 3. Cancellation, memory blocks and upload token lifetime. */
    {
        CHECK(pWerpReportCancel(h) == HR_OK);
        CHECK(pWerpCancelUpload(h) == HR_OK);
        HRESULT (WINAPI *submit)(HANDLE, DWORD, DWORD, DWORD *) = (void *)GetProcAddress(wer, "WerReportSubmit");
        DWORD result = 0;
        CHECK(submit && submit(h, 2, 0, &result) == HR_OK && result == 6);
        uint32_t consent = 0;
        CHECK(pWerpGetReportFinalConsent(h, &consent) == HR_OK && consent == 2);

        BYTE mem_blk[64];
        memset(mem_blk, 0x22, sizeof(mem_blk));
        CHECK(pWerpAddMemoryBlock(h, GetCurrentProcessId(), mem_blk, sizeof(mem_blk), 0x01000000u)
              == HR_OK);

        HANDLE tok = NULL;
        CHECK(pOpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &tok));
        CHECK(tok != NULL);
        CHECK(pWerpSetReportUploadContextToken(h, tok) == HR_OK);
        CHECK(CloseHandle(tok));
        CHECK(pWerpSetReportUploadContextToken(h, NULL) == HR_OK);
        CHECK(pWerpSetReportUploadContextToken(h, (HANDLE)(uintptr_t)0x1234)
              == HR_INVALID_HANDLE);
        CHECK(pWerpSetReportUploadContextToken(NULL, NULL) == HR_FAIL);
    }

    /* 4. WerpAddRegisteredDataToReport & WerpExtractReportFiles in guest temp dir. */
    {
        CHECK(pWerpAddRegisteredDataToReport(NULL, GetCurrentProcess()) == HR_INVALIDARG);
        CHECK(pWerpAddRegisteredDataToReport(h, NULL) == HR_INVALIDARG);
        CHECK(pWerpAddRegisteredDataToReport(h, (HANDLE)(uintptr_t)0x1234) == HR_INVALID_HANDLE);
        CHECK(pWerpAddRegisteredDataToReport(h, GetCurrentProcess()) == HR_NOT_FOUND);

        WCHAR tmp_dir[MAX_PATH];
        DWORD tlen = GetTempPathW(MAX_PATH, tmp_dir);
        CHECK(tlen > 0 && tlen < MAX_PATH - 64);

        WCHAR f1[MAX_PATH], f2[MAX_PATH], out_dir[MAX_PATH], bad_dir[MAX_PATH];
        wcscpy(f1, tmp_dir); wcscat(f1, L"wer52_g_doc.txt");
        wcscpy(f2, tmp_dir); wcscat(f2, L"wer52_g_oth.txt");
        wcscpy(out_dir, tmp_dir); wcscat(out_dir, L"wer52_g_out");
        wcscpy(bad_dir, tmp_dir); wcscat(bad_dir, L"wer52_g_missing_dir");

        CHECK(write_guest_file(f1, "GUEST-DOC-52"));
        CHECK(write_guest_file(f2, "GUEST-OTH-52"));

        BYTE reg_mem[32], excl_mem[16];
        CHECK(pWerRegisterFile(f1, WER_REG_FILE_USER_DOC, 0x0001u) == HR_OK);
        CHECK(pWerRegisterFile(f2, WER_REG_FILE_OTHER, 0x0002u) == HR_OK);
        CHECK(pWerRegisterMemoryBlock(reg_mem, sizeof(reg_mem)) == HR_OK);
        CHECK(pWerRegisterExcludedMemoryBlock(excl_mem, sizeof(excl_mem)) == HR_OK);

        CHECK(pWerpAddRegisteredDataToReport(h, GetCurrentProcess()) == HR_OK);

        DWORD nfiles = 0;
        CHECK(pWerpGetNumFiles(h, &nfiles) == HR_OK && nfiles == 2u);
        DWORD ft0 = 0, fl0 = 0, ft1 = 0, fl1 = 0;
        LPCWSTR d0 = NULL, d1 = NULL;
        CHECK(pWerpGetFileByIndex(h, 0, &ft0, &fl0, &d0, NULL, NULL) == HR_OK);
        CHECK(pWerpGetFileByIndex(h, 1, &ft1, &fl1, &d1, NULL, NULL) == HR_OK);
        CHECK(ft0 == WER_FILE_USER_DOC && fl0 == 0x01800001u);
        CHECK(d0 != NULL && wcscmp(d0, L"wer52_g_doc.txt") == 0);
        CHECK(ft1 == WER_FILE_OTHER && fl1 == 0x00810002u);
        CHECK(d1 != NULL && wcscmp(d1, L"wer52_g_oth.txt") == 0);

        CHECK(pWerUnregisterFile(f1) == HR_OK);
        CHECK(pWerUnregisterFile(f2) == HR_OK);
        CHECK(pWerUnregisterMemoryBlock(reg_mem) == HR_OK);
        CHECK(pWerUnregisterExcludedMemoryBlock(excl_mem) == HR_OK);
        CHECK(pWerpAddRegisteredDataToReport(h, GetCurrentProcess()) == HR_NOT_FOUND);

        /* Add colliding display names plus a skip-extract entry. */
        CHECK(pWerpAddFile(h, f1, (int32_t)WER_FILE_OTHER, 0, L"same.txt", NULL) == HR_OK);
        CHECK(pWerpAddFile(h, f2, (int32_t)WER_FILE_OTHER, 0, L"same.txt", NULL) == HR_OK);
        CHECK(pWerReportAddFile(h, f1, WER_FILE_OTHER, WER_FLAG_SKIP_EXTRACT) == HR_OK);

        CreateDirectoryW(out_dir, NULL);
        CHECK(pWerpExtractReportFiles(h, bad_dir, NULL) == HR_INVALIDARG);
        CHECK(pWerpExtractReportFiles(h, f1, NULL) == HR_INVALIDARG);
        CHECK(pWerpExtractReportFiles(h, NULL, NULL) == HR_INVALIDARG);

        HANDLE cancel_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(cancel_ev != NULL);
        CHECK(pWerpExtractReportFiles(h, out_dir, cancel_ev) == HR_OK);

        WCHAR ext_doc[MAX_PATH], ext_oth[MAX_PATH], ext_dup0[MAX_PATH],
              ext_dup1[MAX_PATH], ext_skip[MAX_PATH];
        wcscpy(ext_doc, out_dir);  wcscat(ext_doc,  L"\\wer52_g_doc.txt");
        wcscpy(ext_oth, out_dir);  wcscat(ext_oth,  L"\\wer52_g_oth.txt");
        wcscpy(ext_dup0, out_dir); wcscat(ext_dup0, L"\\same.txt");
        wcscpy(ext_dup1, out_dir); wcscat(ext_dup1, L"\\1_same.txt");
        wcscpy(ext_skip, out_dir); wcscat(ext_skip, L"\\1_wer52_g_doc.txt");

        CHECK(check_guest_file_text(ext_doc, "GUEST-DOC-52"));
        CHECK(check_guest_file_text(ext_oth, "GUEST-OTH-52"));
        CHECK(check_guest_file_text(ext_dup0, "GUEST-DOC-52"));
        CHECK(check_guest_file_text(ext_dup1, "GUEST-OTH-52"));
        CHECK(GetFileAttributesW(ext_skip) == INVALID_FILE_ATTRIBUTES);

        /* Signaled cancel event aborts with E_ABORT. */
        CHECK(SetEvent(cancel_ev));
        CHECK(pWerpExtractReportFiles(h, out_dir, cancel_ev) == HR_ABORT);
        CHECK(CloseHandle(cancel_ev));

        CHECK(DeleteFileW(ext_doc));
        CHECK(DeleteFileW(ext_oth));
        CHECK(DeleteFileW(ext_dup0));
        CHECK(DeleteFileW(ext_dup1));
        CHECK(RemoveDirectoryW(out_dir));
        CHECK(DeleteFileW(f1));
        CHECK(DeleteFileW(f2));
    }

    /* 5. Close handle and verify closed handle rejection across all exports. */
    CHECK(pWerReportCloseHandle(h) == HR_OK);
    {
        DWORD d = 0;
        BOOL b = FALSE;
        FILETIME ft;
        HANDLE ws = NULL;
        BYTE mem_blk[8];
        CHECK(pWerpGetReportFinalConsent(h, &d) == HR_INVALIDARG);
        CHECK(pWerpGetUploadTime(h, &ft) == HR_INVALIDARG);
        CHECK(pWerpGetResponseId(h, &d, &b) == HR_INVALIDARG);
        CHECK(pWerpGetBucketId(h, &ws) == HR_FAIL);

        CHECK(pWerpReportCancel(h) == HR_INVALIDARG);
        CHECK(pWerpCancelUpload(h) == HR_INVALIDARG);
        CHECK(pWerpAddMemoryBlock(h, 1, mem_blk, sizeof(mem_blk), 0) == HR_INVALIDARG);
        CHECK(pWerpAddRegisteredDataToReport(h, GetCurrentProcess()) == HR_INVALIDARG);
        CHECK(pWerpExtractReportFiles(h, L"C:\\Temp", NULL) == HR_INVALIDARG);
        CHECK(pWerpSetReportUploadContextToken(h, NULL) == HR_FAIL);
    }

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(wer));
    puts("PASS zero_wer52");
    return 0;
}
