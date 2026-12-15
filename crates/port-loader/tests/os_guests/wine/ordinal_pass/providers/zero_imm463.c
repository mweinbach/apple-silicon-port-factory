// Win64 guest verification for win32u.dll!NtUserUpdatePerUserImmEnabling and
// corroborated gpsi->dwSRVIFlags SRVIF_IME (0x4) consumers:
//   - user32!GetSystemMetrics(SM_IMMENABLED = 82) & GetSystemMetricsForDpi(82, dpi)
//   - user32!UpdatePerUserSystemParameters(0, TRUE/FALSE)
//   - win32u IMM syscalls (Create/Destroy/Update/Query/AssociateInputContext,
//     BuildHimcList, DisableThreadIme, Get/SetImeInfoEx, SetImeOwnerWindow,
//     NotifyIMEStatus) + ungated Set/GetImeHotKey
//   - imm32!ImmDisableIME, ImmGetContext, ImmCreateContext, ImmDestroyContext
//
// Strictly guest-local: isolates HKLM via RegOverridePredefKey and restores
// PEB.SessionId, HKLM override, and SRVIF_IME before exit.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define SM_IMMENABLED_IDX           82
#define G_TEB_OFF_PEB               0x60u
#define G_PEB_OFF_SESSION_ID        0x2C0u
#define G_IMEINFOEX_SIZE            352u
#define G_IME_INFO_EX_KBD_LAYOUT    0u
#define G_AICR_FAILED               2u
#define G_STATUS_UNSUCCESSFUL       ((LONG)0xC0000001)
#define G_STATUS_SUCCESS            ((LONG)0x00000000)

typedef BOOL      (WINAPI *PFN_NtUserUpdatePerUserImmEnabling)(void);
typedef ULONG_PTR (WINAPI *PFN_NtUserCreateInputContext)(ULONG_PTR);
typedef BOOL      (WINAPI *PFN_NtUserDestroyInputContext)(ULONG_PTR);
typedef BOOL      (WINAPI *PFN_NtUserUpdateInputContext)(ULONG_PTR, DWORD, ULONG_PTR);
typedef ULONG_PTR (WINAPI *PFN_NtUserQueryInputContext)(ULONG_PTR, DWORD);
typedef DWORD     (WINAPI *PFN_NtUserAssociateInputContext)(HWND, ULONG_PTR, DWORD);
typedef LONG      (WINAPI *PFN_NtUserBuildHimcList)(DWORD, DWORD, ULONG_PTR *, DWORD *);
typedef BOOL      (WINAPI *PFN_NtUserDisableThreadIme)(DWORD);
typedef BOOL      (WINAPI *PFN_NtUserGetImeInfoEx)(void *, DWORD);
typedef BOOL      (WINAPI *PFN_NtUserSetImeInfoEx)(const void *);
typedef BOOL      (WINAPI *PFN_NtUserSetImeOwnerWindow)(HWND, HWND);
typedef void      (WINAPI *PFN_NtUserNotifyIMEStatus)(HWND, DWORD);
typedef BOOL      (WINAPI *PFN_NtUserSetImeHotKey)(DWORD, DWORD, DWORD, ULONG_PTR, DWORD);
typedef BOOL      (WINAPI *PFN_NtUserGetImeHotKey)(DWORD, DWORD *, DWORD *, ULONG_PTR *);

typedef int       (WINAPI *PFN_GetSystemMetrics)(int);
typedef int       (WINAPI *PFN_GetSystemMetricsForDpi)(int, UINT);
typedef BOOL      (WINAPI *PFN_UpdatePerUserSystemParameters)(DWORD, BOOL);
typedef HWND      (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL      (WINAPI *PFN_DestroyWindow)(HWND);

typedef ULONG_PTR (WINAPI *PFN_ImmGetContext)(HWND);
typedef BOOL      (WINAPI *PFN_ImmReleaseContext)(HWND, ULONG_PTR);
typedef ULONG_PTR (WINAPI *PFN_ImmCreateContext)(void);
typedef BOOL      (WINAPI *PFN_ImmDestroyContext)(ULONG_PTR);
typedef BOOL      (WINAPI *PFN_ImmDisableIME)(DWORD);

typedef LSTATUS   (WINAPI *PFN_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LSTATUS   (WINAPI *PFN_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LSTATUS   (WINAPI *PFN_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS   (WINAPI *PFN_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LSTATUS   (WINAPI *PFN_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LSTATUS   (WINAPI *PFN_RegCloseKey)(HKEY);
typedef LSTATUS   (WINAPI *PFN_RegOverridePredefKey)(HKEY, HKEY);

static BYTE *guest_peb(void) {
    BYTE *peb = NULL;
    memcpy(&peb, (const BYTE *)NtCurrentTeb() + G_TEB_OFF_PEB, sizeof(peb));
    return peb;
}

static uint32_t read_peb_session_id(void) {
    uint32_t sid = 0;
    memcpy(&sid, guest_peb() + G_PEB_OFF_SESSION_ID, sizeof(sid));
    return sid;
}

static void write_peb_session_id(uint32_t sid) {
    memcpy(guest_peb() + G_PEB_OFF_SESSION_ID, &sid, sizeof(sid));
}

static const WCHAR kIsoRoot[] = L"Software\\PortFactoryTest\\ZeroImm463";
static const WCHAR kControlWindows[] = L"SYSTEM\\CurrentControlSet\\Control\\Windows";
static const WCHAR kNoInteractive[] = L"NoInteractiveServices";

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE u32  = LoadLibraryW(L"user32.dll");
    HMODULE imm  = LoadLibraryW(L"imm32.dll");
    HMODULE adv  = LoadLibraryW(L"advapi32.dll");
    CHECK(w32u && u32 && imm && adv);

    PFN_NtUserUpdatePerUserImmEnabling pUpdateImm =
        (PFN_NtUserUpdatePerUserImmEnabling)(void *)GetProcAddress(w32u, "NtUserUpdatePerUserImmEnabling");
    PFN_NtUserCreateInputContext pCreateImc =
        (PFN_NtUserCreateInputContext)(void *)GetProcAddress(w32u, "NtUserCreateInputContext");
    PFN_NtUserDestroyInputContext pDestroyImc =
        (PFN_NtUserDestroyInputContext)(void *)GetProcAddress(w32u, "NtUserDestroyInputContext");
    PFN_NtUserUpdateInputContext pUpdateImc =
        (PFN_NtUserUpdateInputContext)(void *)GetProcAddress(w32u, "NtUserUpdateInputContext");
    PFN_NtUserQueryInputContext pQueryImc =
        (PFN_NtUserQueryInputContext)(void *)GetProcAddress(w32u, "NtUserQueryInputContext");
    PFN_NtUserAssociateInputContext pAssocImc =
        (PFN_NtUserAssociateInputContext)(void *)GetProcAddress(w32u, "NtUserAssociateInputContext");
    PFN_NtUserBuildHimcList pBuildHimc =
        (PFN_NtUserBuildHimcList)(void *)GetProcAddress(w32u, "NtUserBuildHimcList");
    PFN_NtUserDisableThreadIme pDisableThreadIme =
        (PFN_NtUserDisableThreadIme)(void *)GetProcAddress(w32u, "NtUserDisableThreadIme");
    PFN_NtUserGetImeInfoEx pGetImeInfoEx =
        (PFN_NtUserGetImeInfoEx)(void *)GetProcAddress(w32u, "NtUserGetImeInfoEx");
    PFN_NtUserSetImeInfoEx pSetImeInfoEx =
        (PFN_NtUserSetImeInfoEx)(void *)GetProcAddress(w32u, "NtUserSetImeInfoEx");
    PFN_NtUserSetImeOwnerWindow pSetImeOwner =
        (PFN_NtUserSetImeOwnerWindow)(void *)GetProcAddress(w32u, "NtUserSetImeOwnerWindow");
    PFN_NtUserNotifyIMEStatus pNotifyIme =
        (PFN_NtUserNotifyIMEStatus)(void *)GetProcAddress(w32u, "NtUserNotifyIMEStatus");
    PFN_NtUserSetImeHotKey pSetHotKey =
        (PFN_NtUserSetImeHotKey)(void *)GetProcAddress(w32u, "NtUserSetImeHotKey");
    PFN_NtUserGetImeHotKey pGetHotKey =
        (PFN_NtUserGetImeHotKey)(void *)GetProcAddress(w32u, "NtUserGetImeHotKey");

    PFN_GetSystemMetrics pGetSystemMetrics =
        (PFN_GetSystemMetrics)(void *)GetProcAddress(u32, "GetSystemMetrics");
    PFN_GetSystemMetricsForDpi pGetSystemMetricsForDpi =
        (PFN_GetSystemMetricsForDpi)(void *)GetProcAddress(u32, "GetSystemMetricsForDpi");
    PFN_UpdatePerUserSystemParameters pUpdatePerUser =
        (PFN_UpdatePerUserSystemParameters)(void *)GetProcAddress(u32, "UpdatePerUserSystemParameters");
    PFN_CreateWindowExW pCreateWindowExW =
        (PFN_CreateWindowExW)(void *)GetProcAddress(u32, "CreateWindowExW");
    PFN_DestroyWindow pDestroyWindow =
        (PFN_DestroyWindow)(void *)GetProcAddress(u32, "DestroyWindow");

    PFN_ImmGetContext pImmGetContext =
        (PFN_ImmGetContext)(void *)GetProcAddress(imm, "ImmGetContext");
    PFN_ImmReleaseContext pImmReleaseContext =
        (PFN_ImmReleaseContext)(void *)GetProcAddress(imm, "ImmReleaseContext");
    PFN_ImmCreateContext pImmCreateContext =
        (PFN_ImmCreateContext)(void *)GetProcAddress(imm, "ImmCreateContext");
    PFN_ImmDestroyContext pImmDestroyContext =
        (PFN_ImmDestroyContext)(void *)GetProcAddress(imm, "ImmDestroyContext");
    PFN_ImmDisableIME pImmDisableIME =
        (PFN_ImmDisableIME)(void *)GetProcAddress(imm, "ImmDisableIME");

    PFN_RegCreateKeyExW pRegCreateKeyExW =
        (PFN_RegCreateKeyExW)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    PFN_RegOpenKeyExW pRegOpenKeyExW =
        (PFN_RegOpenKeyExW)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    PFN_RegSetValueExW pRegSetValueExW =
        (PFN_RegSetValueExW)(void *)GetProcAddress(adv, "RegSetValueExW");
    PFN_RegDeleteValueW pRegDeleteValueW =
        (PFN_RegDeleteValueW)(void *)GetProcAddress(adv, "RegDeleteValueW");
    PFN_RegDeleteTreeW pRegDeleteTreeW =
        (PFN_RegDeleteTreeW)(void *)GetProcAddress(adv, "RegDeleteTreeW");
    PFN_RegCloseKey pRegCloseKey =
        (PFN_RegCloseKey)(void *)GetProcAddress(adv, "RegCloseKey");
    PFN_RegOverridePredefKey pRegOverridePredefKey =
        (PFN_RegOverridePredefKey)(void *)GetProcAddress(adv, "RegOverridePredefKey");

    CHECK(pUpdateImm && pCreateImc && pDestroyImc && pUpdateImc && pQueryImc);
    CHECK(pAssocImc && pBuildHimc && pDisableThreadIme && pGetImeInfoEx && pSetImeInfoEx);
    CHECK(pSetImeOwner && pNotifyIme && pSetHotKey && pGetHotKey);
    CHECK(pGetSystemMetrics && pGetSystemMetricsForDpi && pUpdatePerUser);
    CHECK(pCreateWindowExW && pDestroyWindow);
    CHECK(pImmGetContext && pImmReleaseContext && pImmCreateContext && pImmDestroyContext && pImmDisableIME);
    CHECK(pRegCreateKeyExW && pRegOpenKeyExW && pRegSetValueExW && pRegDeleteValueW);
    CHECK(pRegDeleteTreeW && pRegCloseKey && pRegOverridePredefKey);

    const uint32_t orig_sid = read_peb_session_id();
    CHECK(orig_sid != 0u);

    // 1. Default interactive session: SRVIF_IME is enabled, LastError preserved.
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 1);
    CHECK(pGetSystemMetricsForDpi(SM_IMMENABLED_IDX, 96u) == 1);
    CHECK(pGetSystemMetricsForDpi(SM_IMMENABLED_IDX, 144u) == 1);
    SetLastError(0x46300001u);
    CHECK(pUpdateImm() == TRUE);
    CHECK(GetLastError() == 0x46300001u);
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 1);

    // Create baseline guest window, input context, and IMEINFOEX entry while enabled.
    HWND hwnd = pCreateWindowExW(
        0, L"STATIC", L"imm463", WS_POPUP, 0, 0, 64, 64, NULL, NULL, NULL, NULL);
    CHECK(hwnd != NULL);

    ULONG_PTR himc = pCreateImc((ULONG_PTR)0x4631u);
    CHECK(himc != 0);
    CHECK(pQueryImc(himc, 0u) == (ULONG_PTR)GetCurrentProcessId());

    ULONG_PTR def_ctx = pImmGetContext(hwnd);
    CHECK(def_ctx != 0);
    CHECK(pImmReleaseContext(hwnd, def_ctx));

    BYTE ime_rec[G_IMEINFOEX_SIZE];
    memset(ime_rec, 0, sizeof(ime_rec));
    ULONG_PTR test_hkl = (ULONG_PTR)0xE0010409u;
    memcpy(ime_rec, &test_hkl, sizeof(test_hkl));
    CHECK(pSetImeInfoEx(ime_rec) == TRUE);

    // 2. Isolate HKLM via RegOverridePredefKey and set NoInteractiveServices = 1.
    pRegDeleteTreeW(HKEY_CURRENT_USER, kIsoRoot);
    HKEY h_iso = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(
        HKEY_CURRENT_USER, kIsoRoot, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_iso, &disp
    ) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_LOCAL_MACHINE, h_iso) == ERROR_SUCCESS);

    HKEY h_win = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_LOCAL_MACHINE, kControlWindows, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_win, &disp
    ) == ERROR_SUCCESS);
    DWORD one = 1u;
    CHECK(pRegSetValueExW(
        h_win, kNoInteractive, 0, REG_DWORD, (const BYTE *)&one, sizeof(one)
    ) == ERROR_SUCCESS);

    // Interactive session (orig_sid != 0) ignores NoInteractiveServices=1.
    SetLastError(0x46300002u);
    CHECK(pUpdateImm() == TRUE);
    CHECK(GetLastError() == 0x46300002u);
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 1);

    // Switching PEB.SessionId to service session (0) alone does not mutate latched SRVIF_IME.
    write_peb_session_id(0u);
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 1);

    // 3. NtUserUpdatePerUserImmEnabling in service session with NoInteractiveServices=1 clears SRVIF_IME.
    SetLastError(0x46300003u);
    CHECK(pUpdateImm() == TRUE);
    CHECK(GetLastError() == 0x46300003u);
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 0);
    CHECK(pGetSystemMetricsForDpi(SM_IMMENABLED_IDX, 96u) == 0);
    CHECK(pGetSystemMetricsForDpi(SM_IMMENABLED_IDX, 144u) == 0);

    // Corroborated win32kfull IMM syscalls fail with ERROR_CALL_NOT_IMPLEMENTED (120).
    SetLastError(0);
    CHECK(pCreateImc((ULONG_PTR)0x4632u) == 0);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    SetLastError(0);
    CHECK(pCreateImc(0) == 0);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    SetLastError(0);
    CHECK(pDestroyImc(himc) == FALSE);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    SetLastError(0);
    CHECK(pUpdateImc(himc, 0u, (ULONG_PTR)0x4633u) == FALSE);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    SetLastError(0);
    CHECK(pQueryImc(himc, 0u) == 0);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    // ValidateHwnd runs before SRVIF_IME in AssociateInputContext / SetImeOwnerWindow / NotifyIMEStatus.
    SetLastError(0);
    CHECK(pAssocImc(NULL, himc, 0u) == G_AICR_FAILED);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(pAssocImc(hwnd, himc, 0u) == G_AICR_FAILED);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    ULONG_PTR himc_list[4] = {0, 0, 0, 0};
    DWORD list_cnt = 99u;
    SetLastError(0);
    CHECK(pBuildHimc(0u, 4u, himc_list, &list_cnt) == G_STATUS_UNSUCCESSFUL);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    SetLastError(0);
    CHECK(pDisableThreadIme(0u) == FALSE);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    SetLastError(0);
    CHECK(pImmDisableIME(0u) == FALSE);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    BYTE ime_query[G_IMEINFOEX_SIZE];
    memset(ime_query, 0, sizeof(ime_query));
    memcpy(ime_query, &test_hkl, sizeof(test_hkl));
    SetLastError(0);
    CHECK(pGetImeInfoEx(ime_query, G_IME_INFO_EX_KBD_LAYOUT) == FALSE);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    SetLastError(0);
    CHECK(pSetImeInfoEx(ime_rec) == FALSE);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    SetLastError(0);
    CHECK(pSetImeOwner(NULL, hwnd) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(pSetImeOwner(hwnd, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    SetLastError(0x46300004u);
    pNotifyIme(NULL, 0u);
    CHECK(GetLastError() == 0x46300004u);

    SetLastError(0);
    pNotifyIme(hwnd, 0u);
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);

    // imm32 direct gpsi->dwSRVIFlags & 4 gates return 0/FALSE preserving LastError.
    SetLastError(0x46300005u);
    CHECK(pImmGetContext(hwnd) == 0);
    CHECK(GetLastError() == 0x46300005u);
    CHECK(pImmCreateContext() == 0);
    CHECK(GetLastError() == 0x46300005u);
    CHECK(pImmDestroyContext(himc) == FALSE);
    CHECK(GetLastError() == 0x46300005u);

    // Retail NtUserSetImeHotKey / NtUserGetImeHotKey are NOT gated by SRVIF_IME.
    DWORD hk_id = 0x109u, hk_mod = 0, hk_vk = 0;
    ULONG_PTR hk_hkl = 0;
    CHECK(pSetHotKey(hk_id, 5u, 0x71u, (ULONG_PTR)0x04090409u, 2u) == TRUE);
    CHECK(pGetHotKey(hk_id, &hk_mod, &hk_vk, &hk_hkl) == TRUE);
    CHECK(hk_mod == 5u && hk_vk == 0x71u && hk_hkl == (ULONG_PTR)0x04090409u);
    CHECK(pSetHotKey(hk_id, 0u, 0u, 0u, 1u) == TRUE);

    // 4. user32!UpdatePerUserSystemParameters(0, TRUE) refreshes SRVIF_IME from registry.
    DWORD zero = 0u;
    CHECK(pRegSetValueExW(
        h_win, kNoInteractive, 0, REG_DWORD, (const BYTE *)&zero, sizeof(zero)
    ) == ERROR_SUCCESS);
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 0);
    CHECK(pUpdatePerUser(0u, TRUE) == TRUE);
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 1);

    CHECK(pRegSetValueExW(
        h_win, kNoInteractive, 0, REG_DWORD, (const BYTE *)&one, sizeof(one)
    ) == ERROR_SUCCESS);
    CHECK(pUpdatePerUser(0u, FALSE) == TRUE);
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 1);
    CHECK(pUpdatePerUser(0u, TRUE) == TRUE);
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 0);

    // Deleting NoInteractiveServices defaults to 0 -> re-enables on update.
    CHECK(pRegDeleteValueW(h_win, kNoInteractive) == ERROR_SUCCESS);
    CHECK(pUpdateImm() == TRUE);
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 1);

    // Disable once more, then restore interactive session and re-enable despite NoInteractiveServices=1.
    CHECK(pRegSetValueExW(
        h_win, kNoInteractive, 0, REG_DWORD, (const BYTE *)&one, sizeof(one)
    ) == ERROR_SUCCESS);
    CHECK(pUpdateImm() == TRUE);
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 0);

    write_peb_session_id(orig_sid);
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 0);
    SetLastError(0x46300006u);
    CHECK(pUpdateImm() == TRUE);
    CHECK(GetLastError() == 0x46300006u);
    CHECK(pGetSystemMetrics(SM_IMMENABLED_IDX) == 1);

    // 5. Previously preserved HIMC and IMEINFOEX remain usable once SRVIF_IME is restored.
    CHECK(pQueryImc(himc, 0u) == (ULONG_PTR)GetCurrentProcessId());
    CHECK(pBuildHimc(0u, 4u, himc_list, &list_cnt) == G_STATUS_SUCCESS && list_cnt >= 1u);
    memset(ime_query, 0, sizeof(ime_query));
    memcpy(ime_query, &test_hkl, sizeof(test_hkl));
    CHECK(pGetImeInfoEx(ime_query, G_IME_INFO_EX_KBD_LAYOUT) == TRUE);
    CHECK(pDestroyImc(himc) == TRUE);

    // Clean up HKLM isolation and guest window.
    CHECK(pRegCloseKey(h_win) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_iso) == ERROR_SUCCESS);
    CHECK(pRegDeleteTreeW(HKEY_CURRENT_USER, kIsoRoot) == ERROR_SUCCESS);
    CHECK(pDestroyWindow(hwnd) == TRUE);

    puts("PASS zero_imm463");
    return 0;
}
