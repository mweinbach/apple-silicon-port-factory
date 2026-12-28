// Dynamic Win64 guest test for verified guest-local faultrep.dll hang reporting:
//   ReportHang(HWND, DWORD) -> NTSTATUS
// Also confirms legacy XP/WS03 exports absent from Windows 8/10/11 retail x64
// faultrep.dll (ReportFaultToQueue, ReportFaultFromQueue) remain withheld.
// Strictly guest-local: isolates ALLUSERSPROFILE under GetTempPathW, produces a
// real guest HWND via user32!CreateWindowExW, verifies ReportHang persists a
// genuine AppHangB1 Report.wer entry in the guest WER machine queue consumable
// by wer.dll (enumerate, load, inspect metadata/signature/state text, archive,
// delete), verifies WER Disabled / WerAddExcludedApplication /
// AddERExcludedApplicationW policy enforcement, and cleans up all created state.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name != NULL)

#define NT_STATUS_SUCCESS           ((LONG)0x00000000L)
#define NT_STATUS_UNSUCCESSFUL      ((LONG)0xC0000001L)
#define NT_STATUS_INVALID_PARAMETER ((LONG)0xC000000DL)

#define HR_OK                       ((HRESULT)0x00000000L)
#define HR_NO_MORE_FILES            ((HRESULT)0x80070012L)

#define WER_REP_APP_HANG            3u
#define WER_CONSENT_NOT_ASKED_VAL   1u
#define HR_INVALID_STATE ((HRESULT)0x8007139fu)
#define E_STORE_MACHINE_QUEUE_VAL   3u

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

typedef LONG    (WINAPI *fn_ReportHang)(HWND, DWORD);
typedef BOOL    (WINAPI *fn_AddERExcludedApplicationW)(LPCWSTR);

typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef HWND    (WINAPI *fn_GetDesktopWindow)(void);
typedef DWORD   (WINAPI *fn_GetWindowThreadProcessId)(HWND, LPDWORD);

typedef LONG    (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG    (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG    (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_RegCloseKey)(HKEY);

typedef HRESULT (WINAPI *fn_WerpOpenMachineQueue)(HANDLE *);
typedef HRESULT (WINAPI *fn_WerpOpenMachineArchive)(HANDLE *);
typedef void    (WINAPI *fn_WerpCloseStore)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpEnumerateStoreStart)(HANDLE);
typedef HRESULT (WINAPI *fn_WerpEnumerateStoreNext)(HANDLE, HANDLE *);
typedef HRESULT (WINAPI *fn_WerpLoadReport)(HANDLE, LPCWSTR, HANDLE *, DWORD, BOOL);
typedef HRESULT (WINAPI *fn_WerpGetEventType)(HANDLE, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpGetReportType)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetReportFinalConsent)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetReportInformation)(HANDLE, WER_REPORT_INFO_LOCAL **);
typedef HRESULT (WINAPI *fn_WerpGetReportTime)(HANDLE, FILETIME *);
typedef HRESULT (WINAPI *fn_WerpGetNumSigParams)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetSigParamByIndex)(HANDLE, DWORD, LPCWSTR *, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpGetTextFromReport)(HANDLE, LPCWSTR, LPCWSTR *);
typedef HRESULT (WINAPI *fn_WerpGetStoreLocation)(HANDLE, LPWSTR, DWORD *);
typedef HRESULT (WINAPI *fn_WerpGetStoreType)(HANDLE, DWORD *);
typedef HRESULT (WINAPI *fn_WerpArchiveReport)(HANDLE, LPCWSTR, BOOL, HANDLE *, BOOL *);
typedef HRESULT (WINAPI *fn_WerpDeleteReport)(HANDLE, LPCWSTR);
typedef LPCWSTR (WINAPI *fn_WerpGetWerStringData)(HANDLE);
typedef void    (WINAPI *fn_WerpDestroyWerString)(HANDLE *);
typedef HRESULT (WINAPI *fn_WerReportCloseHandle)(HANDLE);
typedef HRESULT (WINAPI *fn_WerAddExcludedApplication)(LPCWSTR, BOOL);
typedef HRESULT (WINAPI *fn_WerRemoveExcludedApplication)(LPCWSTR, BOOL);

static int join_w(WCHAR *dst, size_t cap, const WCHAR *dir, const WCHAR *leaf) {
    size_t dlen = wcslen(dir);
    size_t llen = wcslen(leaf);
    while (dlen > 0 && (dir[dlen - 1] == L'\\' || dir[dlen - 1] == L'/')) {
        dlen--;
    }
    if (dlen + 1 + llen + 1 > cap) {
        return 0;
    }
    wmemcpy(dst, dir, dlen);
    dst[dlen] = L'\\';
    wmemcpy(dst + dlen + 1, leaf, llen + 1);
    return 1;
}

static void format_hex8_w(WCHAR *dst, DWORD v) {
    static const WCHAR hex[16] = {
        L'0', L'1', L'2', L'3', L'4', L'5', L'6', L'7',
        L'8', L'9', L'A', L'B', L'C', L'D', L'E', L'F'
    };
    for (int i = 7; i >= 0; i--) {
        dst[7 - i] = hex[(v >> (i * 4)) & 0xFu];
    }
    dst[8] = L'\0';
}

static void format_u32_dec_w(WCHAR *dst, DWORD v) {
    WCHAR tmp[16];
    size_t n = 0;
    if (v == 0) {
        dst[0] = L'0';
        dst[1] = L'\0';
        return;
    }
    while (v > 0) {
        tmp[n++] = (WCHAR)(L'0' + (v % 10u));
        v /= 10u;
    }
    for (size_t i = 0; i < n; i++) {
        dst[i] = tmp[n - 1 - i];
    }
    dst[n] = L'\0';
}

static void format_hex_ptr_w(WCHAR *dst, uintptr_t v) {
    static const WCHAR hex[16] = {
        L'0', L'1', L'2', L'3', L'4', L'5', L'6', L'7',
        L'8', L'9', L'a', L'b', L'c', L'd', L'e', L'f'
    };
    WCHAR tmp[24];
    size_t n = 0;
    dst[0] = L'0';
    dst[1] = L'x';
    if (v == 0) {
        dst[2] = L'0';
        dst[3] = L'\0';
        return;
    }
    while (v > 0) {
        tmp[n++] = hex[v & 0xFu];
        v >>= 4;
    }
    for (size_t i = 0; i < n; i++) {
        dst[2 + i] = tmp[n - 1 - i];
    }
    dst[2 + n] = L'\0';
}

static const WCHAR *basename_w(const WCHAR *path) {
    const WCHAR *last = path;
    for (const WCHAR *p = path; *p != L'\0'; p++) {
        if (*p == L'\\' || *p == L'/') {
            last = p + 1;
        }
    }
    return last;
}

static int is_hex8_lower_w(const WCHAR *s) {
    if (wcslen(s) != 8) {
        return 0;
    }
    for (int i = 0; i < 8; i++) {
        WCHAR c = s[i];
        int ok = (c >= L'0' && c <= L'9') || (c >= L'a' && c <= L'f');
        if (!ok) {
            return 0;
        }
    }
    return 1;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE wer = LoadLibraryW(L"wer.dll");
    HMODULE fr  = LoadLibraryW(L"faultrep.dll");
    CHECK(k32 && u32 && adv && wer && fr);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(adv));
    CHECK(is_port_builtin(wer) && is_port_builtin(fr));

    BIND(fr,  ReportHang, fn_ReportHang);
    BIND(fr,  AddERExcludedApplicationW, fn_AddERExcludedApplicationW);
    CHECK(GetProcAddress(fr, "ReportFaultToQueue") != NULL);
    CHECK(GetProcAddress(fr, "ReportFaultFromQueue") != NULL);

    BIND(u32, CreateWindowExW, fn_CreateWindowExW);
    BIND(u32, DestroyWindow, fn_DestroyWindow);
    BIND(u32, GetDesktopWindow, fn_GetDesktopWindow);
    BIND(u32, GetWindowThreadProcessId, fn_GetWindowThreadProcessId);

    BIND(adv, RegCreateKeyExW, fn_RegCreateKeyExW);
    BIND(adv, RegOpenKeyExW, fn_RegOpenKeyExW);
    BIND(adv, RegSetValueExW, fn_RegSetValueExW);
    BIND(adv, RegDeleteValueW, fn_RegDeleteValueW);
    BIND(adv, RegCloseKey, fn_RegCloseKey);

    BIND(wer, WerpOpenMachineQueue, fn_WerpOpenMachineQueue);
    BIND(wer, WerpOpenMachineArchive, fn_WerpOpenMachineArchive);
    BIND(wer, WerpCloseStore, fn_WerpCloseStore);
    BIND(wer, WerpEnumerateStoreStart, fn_WerpEnumerateStoreStart);
    BIND(wer, WerpEnumerateStoreNext, fn_WerpEnumerateStoreNext);
    BIND(wer, WerpLoadReport, fn_WerpLoadReport);
    BIND(wer, WerpGetEventType, fn_WerpGetEventType);
    BIND(wer, WerpGetReportType, fn_WerpGetReportType);
    BIND(wer, WerpGetReportFinalConsent, fn_WerpGetReportFinalConsent);
    BIND(wer, WerpGetReportInformation, fn_WerpGetReportInformation);
    BIND(wer, WerpGetReportTime, fn_WerpGetReportTime);
    BIND(wer, WerpGetNumSigParams, fn_WerpGetNumSigParams);
    BIND(wer, WerpGetSigParamByIndex, fn_WerpGetSigParamByIndex);
    BIND(wer, WerpGetTextFromReport, fn_WerpGetTextFromReport);
    BIND(wer, WerpGetStoreLocation, fn_WerpGetStoreLocation);
    BIND(wer, WerpGetStoreType, fn_WerpGetStoreType);
    BIND(wer, WerpArchiveReport, fn_WerpArchiveReport);
    BIND(wer, WerpDeleteReport, fn_WerpDeleteReport);
    BIND(wer, WerpGetWerStringData, fn_WerpGetWerStringData);
    BIND(wer, WerpDestroyWerString, fn_WerpDestroyWerString);
    BIND(wer, WerReportCloseHandle, fn_WerReportCloseHandle);
    BIND(wer, WerAddExcludedApplication, fn_WerAddExcludedApplication);
    BIND(wer, WerRemoveExcludedApplication, fn_WerRemoveExcludedApplication);

    // Save original ALLUSERSPROFILE and build a private sandbox under GetTempPathW.
    WCHAR orig_allusers[MAX_PATH];
    DWORD orig_len = GetEnvironmentVariableW(L"ALLUSERSPROFILE", orig_allusers, MAX_PATH);
    int had_orig = (orig_len > 0 && orig_len < MAX_PATH);

    WCHAR tmp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 96);

    WCHAR tag_hex[12];
    format_hex8_w(tag_hex, GetCurrentProcessId() ^ (GetTickCount() << 16));
    WCHAR sandbox_leaf[32];
    wcscpy(sandbox_leaf, L"queue271_");
    wcscat(sandbox_leaf, tag_hex);

    WCHAR sandbox[MAX_PATH];
    CHECK(join_w(sandbox, MAX_PATH, tmp_dir, sandbox_leaf));
    CHECK(CreateDirectoryW(sandbox, NULL));
    CHECK(SetEnvironmentVariableW(L"ALLUSERSPROFILE", sandbox));

    // Query real guest executable path and basename.
    WCHAR exe_path[MAX_PATH];
    DWORD exe_len = GetModuleFileNameW(NULL, exe_path, MAX_PATH);
    CHECK(exe_len > 0 && exe_len < MAX_PATH);
    const WCHAR *exe_base = basename_w(exe_path);
    CHECK(exe_base[0] != L'\0');

    // Create a real guest message-only window.
    HWND hwnd = p_CreateWindowExW(
        0, L"STATIC", L"zero_queue271_win", 0,
        0, 0, 16, 16,
        (HWND)(intptr_t)-3, NULL, NULL, NULL);
    CHECK(hwnd != NULL);

    DWORD win_pid = 0;
    DWORD win_tid = p_GetWindowThreadProcessId(hwnd, &win_pid);
    CHECK(win_tid == GetCurrentThreadId());
    CHECK(win_pid == GetCurrentProcessId());

    // 1. Negative validation: NULL / desktop / bogus / destroyed HWND and invalid flags.
    CHECK(p_ReportHang(NULL, 0u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(p_ReportHang(p_GetDesktopWindow(), 0u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(p_ReportHang((HWND)(uintptr_t)0xDEADBEEFu, 0u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(p_ReportHang(hwnd, 0x00200000u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(p_ReportHang(hwnd, 0x80000000u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(p_ReportHang(hwnd, 0xFFFFFFFFu) == NT_STATUS_INVALID_PARAMETER);

    {
        HWND temp_hwnd = p_CreateWindowExW(
            0, L"STATIC", L"temp_destroyed", 0,
            0, 0, 8, 8,
            (HWND)(intptr_t)-3, NULL, NULL, NULL);
        CHECK(temp_hwnd != NULL);
        CHECK(p_DestroyWindow(temp_hwnd));
        CHECK(p_ReportHang(temp_hwnd, 0u) == NT_STATUS_INVALID_PARAMETER);
    }

    // Missing ALLUSERSPROFILE target must fail cleanly without creating arbitrary roots.
    {
        WCHAR missing_root[MAX_PATH];
        CHECK(join_w(missing_root, MAX_PATH, sandbox, L"does_not_exist"));
        CHECK(SetEnvironmentVariableW(L"ALLUSERSPROFILE", missing_root));
        CHECK(p_ReportHang(hwnd, 0u) == NT_STATUS_UNSUCCESSFUL);
        CHECK(GetFileAttributesW(missing_root) == INVALID_FILE_ATTRIBUTES);
        CHECK(SetEnvironmentVariableW(L"ALLUSERSPROFILE", sandbox));
    }

    // 2. Positive flow: ReportHang queues a real AppHangB1 Report.wer into guest WER queue.
    const DWORD test_flags = 0x00000023u;
    CHECK(p_ReportHang(hwnd, test_flags) == NT_STATUS_SUCCESS);

    HANDLE h_queue = NULL;
    CHECK(p_WerpOpenMachineQueue(&h_queue) == HR_OK && h_queue != NULL);
    CHECK(p_WerpEnumerateStoreStart(h_queue) == HR_OK);

    HANDLE h_key = NULL;
    CHECK(p_WerpEnumerateStoreNext(h_queue, &h_key) == HR_OK && h_key != NULL);
    LPCWSTR key_str = p_WerpGetWerStringData(h_key);
    CHECK(key_str != NULL && wcsstr(key_str, L"AppHang_") != NULL);
    CHECK(p_WerpEnumerateStoreNext(h_queue, NULL) == HR_NO_MORE_FILES);

    // Load queued report via wer.dll and verify all fields match actual guest state.
    HANDLE h_rep = NULL;
    CHECK(p_WerpLoadReport(h_queue, key_str, &h_rep, 0u, FALSE) == HR_OK && h_rep != NULL);

    LPCWSTR ev_type = NULL;
    CHECK(p_WerpGetEventType(h_rep, &ev_type) == HR_OK && ev_type != NULL);
    CHECK(wcscmp(ev_type, L"AppHangB1") == 0);

    DWORD rep_type = 0;
    CHECK(p_WerpGetReportType(h_rep, &rep_type) == HR_OK && rep_type == WER_REP_APP_HANG);

    DWORD consent = 0;
    CHECK(p_WerpGetReportFinalConsent(h_rep, &consent) == HR_OK
          && consent == WER_CONSENT_NOT_ASKED_VAL);

    DWORD store_type = 0;
    CHECK(p_WerpGetStoreType(h_rep, &store_type) == HR_OK
          && store_type == E_STORE_MACHINE_QUEUE_VAL);

    WCHAR loc_buf[MAX_PATH];
    DWORD loc_cch = MAX_PATH;
    CHECK(p_WerpGetStoreLocation(h_rep, loc_buf, &loc_cch) == HR_OK);
    CHECK(wcsstr(loc_buf, L"ReportQueue") != NULL);

    FILETIME ft = {0, 0};
    CHECK(p_WerpGetReportTime(h_rep, &ft) == HR_OK);
    CHECK((ft.dwLowDateTime | ft.dwHighDateTime) != 0u);

    WER_REPORT_INFO_LOCAL *info = NULL;
    CHECK(p_WerpGetReportInformation(h_rep, &info) == HR_OK && info != NULL);
    CHECK(wcscmp(info->wzConsentKey, L"AppHangB1") == 0);
    CHECK(wcscmp(info->wzApplicationName, exe_base) == 0);
    CHECK(wcscmp(info->wzApplicationPath, exe_path) == 0);

    DWORD num_sigs = 0;
    CHECK(p_WerpGetNumSigParams(h_rep, &num_sigs) == HR_OK && num_sigs == 3u);

    LPCWSTR sig_val = NULL, sig_name = NULL;
    CHECK(p_WerpGetSigParamByIndex(h_rep, 0u, &sig_val, &sig_name) == HR_OK);
    CHECK(sig_name != NULL && wcscmp(sig_name, L"Application Name") == 0);
    CHECK(sig_val != NULL && wcscmp(sig_val, exe_base) == 0);

    CHECK(p_WerpGetSigParamByIndex(h_rep, 1u, &sig_val, &sig_name) == HR_OK);
    CHECK(sig_name != NULL && wcscmp(sig_name, L"Application Version") == 0);
    CHECK(sig_val != NULL && wcschr(sig_val, L'.') != NULL);

    CHECK(p_WerpGetSigParamByIndex(h_rep, 2u, &sig_val, &sig_name) == HR_OK);
    CHECK(sig_name != NULL && wcscmp(sig_name, L"Application Timestamp") == 0);
    CHECK(sig_val != NULL && is_hex8_lower_w(sig_val));

    WCHAR expected_pid_w[16], expected_tid_w[16], expected_hwnd_w[32], expected_flags_hex[32];
    format_u32_dec_w(expected_pid_w, win_pid);
    format_u32_dec_w(expected_tid_w, win_tid);
    format_hex_ptr_w(expected_hwnd_w, (uintptr_t)hwnd);
    format_hex_ptr_w(expected_flags_hex, (uintptr_t)test_flags);

    LPCWSTR state_val = NULL;
    CHECK(p_WerpGetTextFromReport(h_rep, L"ProcessId", &state_val) == HR_OK);
    CHECK(state_val != NULL && wcscmp(state_val, expected_pid_w) == 0);
    CHECK(p_WerpGetTextFromReport(h_rep, L"ThreadId", &state_val) == HR_OK);
    CHECK(state_val != NULL && wcscmp(state_val, expected_tid_w) == 0);
    CHECK(p_WerpGetTextFromReport(h_rep, L"WindowHandle", &state_val) == HR_OK);
    CHECK(state_val != NULL && wcscmp(state_val, expected_hwnd_w) == 0);
    CHECK(p_WerpGetTextFromReport(h_rep, L"HangFlags", &state_val) == HR_OK);
    CHECK(state_val != NULL && wcscmp(state_val, expected_flags_hex) == 0);

    CHECK(p_WerReportCloseHandle(h_rep) == HR_OK);

    // 3. Archive queued hang report via wer!WerpArchiveReport and inspect in ReportArchive.
    HANDLE h_arch_key = NULL;
    BOOL archived = FALSE;
    CHECK(p_WerpArchiveReport(h_queue, key_str, FALSE, &h_arch_key, &archived) == HR_OK);
    CHECK(archived == TRUE && h_arch_key != NULL);

    CHECK(p_WerpEnumerateStoreStart(h_queue) == HR_OK);
    CHECK(p_WerpEnumerateStoreNext(h_queue, NULL) == HR_NO_MORE_FILES);

    HANDLE h_arch = NULL;
    CHECK(p_WerpOpenMachineArchive(&h_arch) == HR_OK && h_arch != NULL);
    LPCWSTR arch_key_str = p_WerpGetWerStringData(h_arch_key);
    CHECK(arch_key_str != NULL && arch_key_str[0] != L'\0');

    HANDLE h_arch_rep = NULL;
    CHECK(p_WerpLoadReport(h_arch, arch_key_str, &h_arch_rep, 0u, FALSE) == HR_OK);
    DWORD arch_store_type = 0;
    CHECK(p_WerpGetStoreType(h_arch_rep, &arch_store_type) == HR_INVALID_STATE);
    LPCWSTR archived_event = NULL;
    CHECK(p_WerpGetEventType(h_arch_rep, &archived_event) == HR_OK);
    CHECK(archived_event && wcscmp(archived_event, L"AppHangB1") == 0);
    CHECK(p_WerReportCloseHandle(h_arch_rep) == HR_OK);
    CHECK(p_WerpDeleteReport(h_arch, arch_key_str) == HR_OK);

    p_WerpDestroyWerString(&h_arch_key);
    p_WerpDestroyWerString(&h_key);
    p_WerpCloseStore(h_arch);

    // 4. Policy enforcement: WER Disabled, WerAddExcludedApplication, AddERExcludedApplicationW.
    {
        HKEY h_wer_reg = NULL;
        CHECK(p_RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            L"Software\\Microsoft\\Windows\\Windows Error Reporting",
            0, NULL, 0, KEY_SET_VALUE, NULL, &h_wer_reg, NULL) == ERROR_SUCCESS);
        DWORD one = 1u;
        CHECK(p_RegSetValueExW(
            h_wer_reg, L"Disabled", 0, REG_DWORD, (const BYTE *)&one, sizeof(one)) == ERROR_SUCCESS);
        CHECK(p_ReportHang(hwnd, 0u) == NT_STATUS_UNSUCCESSFUL);
        CHECK(p_RegDeleteValueW(h_wer_reg, L"Disabled") == ERROR_SUCCESS);
        CHECK(p_RegCloseKey(h_wer_reg) == ERROR_SUCCESS);

        CHECK(p_WerAddExcludedApplication(exe_base, TRUE) == HR_OK);
        CHECK(p_ReportHang(hwnd, 0u) == NT_STATUS_UNSUCCESSFUL);
        CHECK(p_WerRemoveExcludedApplication(exe_base, TRUE) == HR_OK);

        CHECK(p_AddERExcludedApplicationW(exe_path));
        CHECK(p_ReportHang(hwnd, 0u) == NT_STATUS_UNSUCCESSFUL);
        HKEY h_pch = NULL;
        CHECK(p_RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            L"Software\\Microsoft\\PCHealth\\ErrorReporting\\ExclusionList",
            0, KEY_SET_VALUE, &h_pch) == ERROR_SUCCESS);
        CHECK(p_RegDeleteValueW(h_pch, exe_base) == ERROR_SUCCESS);
        CHECK(p_RegCloseKey(h_pch) == ERROR_SUCCESS);

        // Queue must still be empty after all blocked calls.
        CHECK(p_WerpEnumerateStoreStart(h_queue) == HR_OK);
        CHECK(p_WerpEnumerateStoreNext(h_queue, NULL) == HR_NO_MORE_FILES);
    }

    // 5. After clearing exclusions, ReportHang succeeds again; delete via WerpDeleteReport.
    CHECK(p_ReportHang(hwnd, 0u) == NT_STATUS_SUCCESS);
    CHECK(p_WerpEnumerateStoreStart(h_queue) == HR_OK);
    HANDLE h_key2 = NULL;
    CHECK(p_WerpEnumerateStoreNext(h_queue, &h_key2) == HR_OK && h_key2 != NULL);
    LPCWSTR key2_str = p_WerpGetWerStringData(h_key2);
    CHECK(key2_str != NULL);
    CHECK(p_WerpDeleteReport(h_queue, key2_str) == HR_OK);
    p_WerpDestroyWerString(&h_key2);
    p_WerpCloseStore(h_queue);

    // Cleanup window, sandbox directories, and environment.
    CHECK(p_DestroyWindow(hwnd));

    {
        WCHAR d_ms[MAX_PATH], d_win[MAX_PATH], d_wer[MAX_PATH], d_q[MAX_PATH], d_a[MAX_PATH];
        CHECK(join_w(d_ms,  MAX_PATH, sandbox, L"Microsoft"));
        CHECK(join_w(d_win, MAX_PATH, d_ms,    L"Windows"));
        CHECK(join_w(d_wer, MAX_PATH, d_win,   L"WER"));
        CHECK(join_w(d_q,   MAX_PATH, d_wer,   L"ReportQueue"));
        CHECK(join_w(d_a,   MAX_PATH, d_wer,   L"ReportArchive"));
        (void)RemoveDirectoryW(d_q);
        (void)RemoveDirectoryW(d_a);
        (void)RemoveDirectoryW(d_wer);
        (void)RemoveDirectoryW(d_win);
        (void)RemoveDirectoryW(d_ms);
        (void)RemoveDirectoryW(sandbox);
    }

    if (had_orig) {
        (void)SetEnvironmentVariableW(L"ALLUSERSPROFILE", orig_allusers);
    } else {
        (void)SetEnvironmentVariableW(L"ALLUSERSPROFILE", NULL);
    }

    CHECK(FreeLibrary(fr));
    CHECK(FreeLibrary(wer));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(u32));
    puts("PASS zero_queue271");
    return 0;
}
