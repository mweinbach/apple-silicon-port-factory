// Dynamic Win64 guest test for verified historical WS03 SP2 x64 shdocvw.dll
// ordinal-only (-noname) export #175 (DetectAndFixAssociations).
//
// Retail PE/PDB evidence:
// - WS03 SP2 QFE x64 shdocvw.dll 6.00.3790.5662 (KB3065822, PDB
//   F9D86C68FE0C4F86A53FCE957B1E68F62):
//   - #175 DetectAndFixAssociations (RVA 0xbf520): void WINAPI (void)
//   - AssociationDialogProc (RVA 0xbe990) on dialog 0x1160 with checkbox
//     0x1161, IDYES (6), IDNO (7), ShowedCheckBrowser first-run behavior,
//     SetCheckAssociations (0xbed50), and IsCheckAssociationsOn (0xbee02).
//   - IsIEDefaultBrowser (0xbf630), InstallRegAssoc (0xbeb40),
//     InstallAfterConfirmation (0xbec70), HTReg_* helpers, and retail regsets
//     0x162768 / 0x1627a0 / 0x1627c0 / 0x160bb0 / 0xbece0 / 0xbecf0.
//
// Strictly guest-local via RegOverridePredefKey sandboxing; cleans up all
// temporary registry keys, hooks, and windows before exit.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define G_ERROR_INVALID_DATA                     13u
#define G_ERROR_BUSY                             170u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u
#define G_WH_CALLWNDPROC                         4
#define G_WM_SETTINGCHANGE                       0x001Au
#define G_WM_GETMINMAXINFO                       0x0024u
#define G_WM_WINDOWPOSCHANGED                    0x0047u
#define G_BM_GETCHECK                            0x00F0u
#define G_BM_CLICK                               0x00F5u
#define G_WM_COMMAND                             0x0111u

#define G_IDYES                                  6
#define G_IDNO                                   7
#define G_IDC_CHECK_ASSOCIATIONS                 0x1161

#define G_RRF_RT_REG_SZ                          0x00000002u
#define G_RRF_RT_REG_EXPAND_SZ                   0x00000004u
#define G_RRF_RT_REG_DWORD                       0x00000010u
#define G_RRF_NOEXPAND                           0x10000000u

#define G_ASSOCSTR_COMMAND                       1u
#define G_ASSOCSTR_FRIENDLYDOCNAME               3u
#define G_ASSOCSTR_DDEAPPLICATION                9u
#define G_ASSOCSTR_DDETOPIC                      10u
#define G_ASSOCSTR_CONTENTTYPE                   14u

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT Win64 size");

typedef void    (WINAPI *fn_DetectAndFixAssociations)(void);
typedef BOOL    (WINAPI *fn_SHIsRegisteredClient)(LPCWSTR);
typedef HRESULT (WINAPI *fn_AssocQueryStringW)(DWORD, DWORD, LPCWSTR, LPCWSTR, LPWSTR, DWORD *);

typedef ATOM    (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowVisible)(HWND);
typedef BOOL    (WINAPI *fn_GetWindowRect)(HWND, RECT *);
typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef BOOL    (WINAPI *fn_EnableWindow)(HWND, BOOL);
typedef BOOL    (WINAPI *fn_EndDialog)(HWND, INT_PTR);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);

typedef LONG    (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, const SECURITY_ATTRIBUTES *, PHKEY, LPDWORD);
typedef LONG    (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *fn_RegGetValueW)(HKEY, LPCWSTR, LPCWSTR, DWORD, LPDWORD, PVOID, LPDWORD);
typedef LONG    (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_RegCloseKey)(HKEY);
typedef LONG    (WINAPI *fn_RegOverridePredefKey)(HKEY, HKEY);

static fn_DetectAndFixAssociations g_DetectAndFixAssociations;
static fn_DefWindowProcW   g_DefWindowProcW;
static fn_IsWindowVisible  g_IsWindowVisible;
static fn_GetWindowRect    g_GetWindowRect;
static fn_CallNextHookEx   g_CallNextHookEx;
static fn_GetDlgItem       g_GetDlgItem;
static fn_EnableWindow     g_EnableWindow;
static fn_EndDialog        g_EndDialog;
static fn_PostMessageW     g_PostMessageW;
static fn_SendMessageW     g_SendMessageW;
static fn_RegGetValueW     g_RegGetValueW;

enum {
    MODE_NONE = 0,
    MODE_FIRST_RUN_CLICK_NO = 1,
    MODE_TOGGLE_AND_CLICK_YES = 2,
    MODE_UNCHECK_AND_CLICK_YES = 3,
    MODE_SPOOF_ENDDIALOG_YES = 4,
    MODE_FORGED_CMD_AND_REENTRY_NO = 5,
};

static int     g_mode = MODE_NONE;
static int     g_shown_count = 0;
static LRESULT g_initial_check = -1;
static LRESULT g_after_toggle_1 = -1;
static LRESULT g_after_toggle_2 = -1;
static BOOL    g_showed_seen_in_dialog = FALSE;
static BOOL    g_mmi_matched = FALSE;
static DWORD   g_hook_reentry_err = 0u;
static int     g_setting_change_hits = 0;
static BOOL    g_setting_view_ok = FALSE;
static BOOL    g_setting_free_rejected = FALSE;
static DWORD   g_setting_reentry_err = 0u;

static BOOL reg_eq_w(HKEY root, LPCWSTR sub, LPCWSTR name, DWORD rrf, LPCWSTR expected) {
    WCHAR buf[512];
    DWORD cb = sizeof(buf);
    DWORD ty = 0;
    if (g_RegGetValueW(root, sub, name, rrf, &ty, buf, &cb) != ERROR_SUCCESS) {
        return FALSE;
    }
    return lstrcmpW(buf, expected) == 0;
}

static LRESULT CALLBACK listener_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == G_WM_SETTINGCHANGE && lp != 0) {
        LPCWSTR area = (LPCWSTR)(uintptr_t)lp;
        if (lstrcmpiW(area, L"Software\\Clients\\StartMenuInternet") == 0) {
            HANDLE heap = GetProcessHeap();
            SIZE_T expected = (SIZE_T)(lstrlenW(area) + 1) * sizeof(WCHAR);
            SIZE_T actual = HeapSize(heap, 0u, (const void *)(uintptr_t)lp);
            g_setting_view_ok = (actual == expected);
            g_setting_free_rejected = !HeapFree(heap, 0u, (void *)(uintptr_t)lp);
            if (g_DetectAndFixAssociations != NULL) {
                SetLastError(0u);
                g_DetectAndFixAssociations();
                g_setting_reentry_err = GetLastError();
            }
            g_setting_change_hits++;
        }
    }
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK driver_hook(int code, WPARAM wp, LPARAM lp) {
    if (code >= 0 && lp != 0) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lp;
        if (cwp->message == G_WM_WINDOWPOSCHANGED && g_IsWindowVisible(cwp->hwnd)) {
            HWND hdlg = cwp->hwnd;
            HWND hchk = g_GetDlgItem(hdlg, G_IDC_CHECK_ASSOCIATIONS);
            HWND hyes = g_GetDlgItem(hdlg, G_IDYES);
            HWND hno  = g_GetDlgItem(hdlg, G_IDNO);
            if (hchk != NULL && hyes != NULL && hno != NULL && g_mode != MODE_NONE) {
                int mode = g_mode;
                g_mode = MODE_NONE;
                g_shown_count++;

                g_initial_check = g_SendMessageW(hchk, G_BM_GETCHECK, 0, 0);
                g_showed_seen_in_dialog = reg_eq_w(
                    HKEY_CURRENT_USER,
                    L"Software\\Microsoft\\Internet Explorer\\Main",
                    L"ShowedCheckBrowser",
                    G_RRF_RT_REG_SZ,
                    L"Yes"
                );

                // Exercise retail WM_GETMINMAXINFO handler (0xbeadc..0xbeb15).
                RECT rc;
                MINMAXINFO mmi;
                memset(&rc, 0, sizeof(rc));
                memset(&mmi, 0, sizeof(mmi));
                if (g_GetWindowRect(hdlg, &rc)) {
                    g_SendMessageW(hdlg, G_WM_GETMINMAXINFO, 0, (LPARAM)(uintptr_t)&mmi);
                    g_mmi_matched =
                        (mmi.ptMaxSize.x == (rc.right - rc.left)) &&
                        (mmi.ptMaxSize.y == (rc.bottom - rc.top)) &&
                        (mmi.ptMaxPosition.x == rc.left) &&
                        (mmi.ptMaxPosition.y == rc.top);
                }

                if (mode == MODE_FIRST_RUN_CLICK_NO) {
                    g_PostMessageW(hno, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_TOGGLE_AND_CLICK_YES) {
                    // Toggle checkbox off then back on via real BM_CLICK.
                    g_SendMessageW(hchk, G_BM_CLICK, 0, 0);
                    g_after_toggle_1 = g_SendMessageW(hchk, G_BM_GETCHECK, 0, 0);
                    g_SendMessageW(hchk, G_BM_CLICK, 0, 0);
                    g_after_toggle_2 = g_SendMessageW(hchk, G_BM_GETCHECK, 0, 0);
                    g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_UNCHECK_AND_CLICK_YES) {
                    // Uncheck via real BM_CLICK, then accept with IDYES.
                    g_SendMessageW(hchk, G_BM_CLICK, 0, 0);
                    g_after_toggle_1 = g_SendMessageW(hchk, G_BM_GETCHECK, 0, 0);
                    g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_SPOOF_ENDDIALOG_YES) {
                    // Direct EndDialog(hdlg, IDYES) bypass must be rejected.
                    g_EndDialog(hdlg, G_IDYES);
                } else if (mode == MODE_FORGED_CMD_AND_REENTRY_NO) {
                    // Reentry inside active dialog must fail ERROR_BUSY.
                    SetLastError(0u);
                    g_DetectAndFixAssociations();
                    g_hook_reentry_err = GetLastError();
                    // Forged WM_COMMANDs (null lParam, wrong lParam, non-zero notify, disabled IDYES).
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDYES, 0);
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDYES, (LPARAM)(uintptr_t)hno);
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)((1u << 16) | (unsigned)G_IDYES), (LPARAM)(uintptr_t)hyes);
                    g_EnableWindow(hyes, FALSE);
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDYES, (LPARAM)(uintptr_t)hyes);
                    // Legitimate IDNO click dismisses cleanly.
                    g_PostMessageW(hno, G_BM_CLICK, 0, 0);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wp, lp);
}

static BOOL set_reg_sz(
    fn_RegCreateKeyExW pCreate,
    fn_RegSetValueExW pSet,
    fn_RegCloseKey pClose,
    HKEY root,
    LPCWSTR sub,
    LPCWSTR name,
    LPCWSTR val
) {
    HKEY hk = NULL;
    if (pCreate(root, sub, 0, NULL, REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS, NULL, &hk, NULL) != ERROR_SUCCESS) {
        return FALSE;
    }
    DWORD bytes = (DWORD)((lstrlenW(val) + 1) * sizeof(WCHAR));
    LONG rc = pSet(hk, name, 0, REG_SZ, (const BYTE *)val, bytes);
    pClose(hk);
    return rc == ERROR_SUCCESS;
}

static BOOL create_reg_key(
    fn_RegCreateKeyExW pCreate,
    fn_RegCloseKey pClose,
    HKEY root,
    LPCWSTR sub
) {
    HKEY hk = NULL;
    if (pCreate(root, sub, 0, NULL, REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS, NULL, &hk, NULL) != ERROR_SUCCESS) {
        return FALSE;
    }
    pClose(hk);
    return TRUE;
}

static BOOL assoc_eq_w(
    fn_AssocQueryStringW pAssoc,
    DWORD kind,
    LPCWSTR assoc,
    LPCWSTR extra,
    LPCWSTR expected
) {
    WCHAR buf[512];
    DWORD cch = (DWORD)(sizeof(buf) / sizeof(WCHAR));
    HRESULT hr = pAssoc(0, kind, assoc, extra, buf, &cch);
    return SUCCEEDED(hr) && lstrcmpW(buf, expected) == 0;
}

int main(void) {
    HMODULE shdocvw = LoadLibraryW(L"shdocvw.dll");
    HMODULE shlwapi = LoadLibraryW(L"shlwapi.dll");
    HMODULE user32  = LoadLibraryW(L"user32.dll");
    HMODULE advapi  = LoadLibraryW(L"advapi32.dll");
    CHECK(shdocvw && shlwapi && user32 && advapi);

    // #175 must be private ordinal-only (-noname).
    fn_DetectAndFixAssociations detect =
        (fn_DetectAndFixAssociations)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(175));
    CHECK(detect != NULL);
    CHECK(GetProcAddress(shdocvw, "DetectAndFixAssociations") == NULL);

    fn_SHIsRegisteredClient pSHIsRegisteredClient =
        (fn_SHIsRegisteredClient)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(191));
    CHECK(pSHIsRegisteredClient != NULL);

    GET(shlwapi, fn_AssocQueryStringW, AssocQueryStringW);
    GET(user32,  fn_RegisterClassExW, RegisterClassExW);
    GET(user32,  fn_UnregisterClassW, UnregisterClassW);
    GET(user32,  fn_CreateWindowExW, CreateWindowExW);
    GET(user32,  fn_DestroyWindow, DestroyWindow);
    GET(user32,  fn_DefWindowProcW, DefWindowProcW);
    GET(user32,  fn_IsWindowVisible, IsWindowVisible);
    GET(user32,  fn_GetWindowRect, GetWindowRect);
    GET(user32,  fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(user32,  fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(user32,  fn_CallNextHookEx, CallNextHookEx);
    GET(user32,  fn_GetDlgItem, GetDlgItem);
    GET(user32,  fn_EnableWindow, EnableWindow);
    GET(user32,  fn_EndDialog, EndDialog);
    GET(user32,  fn_PostMessageW, PostMessageW);
    GET(user32,  fn_SendMessageW, SendMessageW);

    GET(advapi,  fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(advapi,  fn_RegSetValueExW, RegSetValueExW);
    GET(advapi,  fn_RegGetValueW, RegGetValueW);
    GET(advapi,  fn_RegDeleteValueW, RegDeleteValueW);
    GET(advapi,  fn_RegDeleteTreeW, RegDeleteTreeW);
    GET(advapi,  fn_RegCloseKey, RegCloseKey);
    GET(advapi,  fn_RegOverridePredefKey, RegOverridePredefKey);

    g_DetectAndFixAssociations = detect;
    g_DefWindowProcW  = pDefWindowProcW;
    g_IsWindowVisible = pIsWindowVisible;
    g_GetWindowRect   = pGetWindowRect;
    g_CallNextHookEx  = pCallNextHookEx;
    g_GetDlgItem      = pGetDlgItem;
    g_EnableWindow    = pEnableWindow;
    g_EndDialog       = pEndDialog;
    g_PostMessageW    = pPostMessageW;
    g_SendMessageW    = pSendMessageW;
    g_RegGetValueW    = pRegGetValueW;

    // Create isolated HKCR/HKCU/HKLM sandbox keys under HKCU before remapping.
    const WCHAR sandbox_root_name[] = L"PortTestsAssoc450";
    HKEY sb_root = NULL, sb_hkcr = NULL, sb_hkcu = NULL, sb_hklm = NULL;
    CHECK(pRegCreateKeyExW(HKEY_CURRENT_USER, sandbox_root_name, 0, NULL, REG_OPTION_NON_VOLATILE,
                           KEY_ALL_ACCESS, NULL, &sb_root, NULL) == ERROR_SUCCESS);
    CHECK(pRegCreateKeyExW(sb_root, L"HKCR", 0, NULL, REG_OPTION_NON_VOLATILE,
                           KEY_ALL_ACCESS, NULL, &sb_hkcr, NULL) == ERROR_SUCCESS);
    CHECK(pRegCreateKeyExW(sb_root, L"HKCU", 0, NULL, REG_OPTION_NON_VOLATILE,
                           KEY_ALL_ACCESS, NULL, &sb_hkcu, NULL) == ERROR_SUCCESS);
    CHECK(pRegCreateKeyExW(sb_root, L"HKLM", 0, NULL, REG_OPTION_NON_VOLATILE,
                           KEY_ALL_ACCESS, NULL, &sb_hklm, NULL) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(sb_root) == ERROR_SUCCESS);

    CHECK(pRegOverridePredefKey(HKEY_CLASSES_ROOT, sb_hkcr) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER, sb_hkcu) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_LOCAL_MACHINE, sb_hklm) == ERROR_SUCCESS);

    // Top-level listener window for WM_SETTINGCHANGE broadcast verification.
    const WCHAR cls_name[] = L"PortTestsAssoc450Listener";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = listener_wndproc;
    wc.lpszClassName = cls_name;
    CHECK(pRegisterClassExW(&wc) != 0);
    HWND hlisten = pCreateWindowExW(
        0, cls_name, L"Assoc450Listener", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(hlisten != NULL);

    const WCHAR ie_main[] = L"Software\\Microsoft\\Internet Explorer\\Main";
    const WCHAR start_menu[] = L"Software\\Clients\\StartMenuInternet";
    const WCHAR ie_wow64_path[] = L"C:\\Program Files (x86)\\Internet Explorer\\iexplore.exe";
    const WCHAR ie_native_path[] = L"C:\\Program Files\\Internet Explorer\\iexplore.exe";
    const WCHAR ie_http_cmd[] = L"\"C:\\Program Files (x86)\\Internet Explorer\\iexplore.exe\" -nohome";
    const WCHAR ie_htm_cmd[]  = L"\"C:\\Program Files (x86)\\Internet Explorer\\iexplore.exe\" %1";
    const WCHAR ie_native_cmd[] = L"\"C:\\Program Files\\Internet Explorer\\iexplore.exe\"";

    CHECK(create_reg_key(pRegCreateKeyExW, pRegCloseKey, HKEY_CURRENT_USER, ie_main));
    CHECK(set_reg_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                     HKEY_CURRENT_USER, start_menu, NULL, L"OtherBrowser"));

    // 1. Headless refusal without an active guest hook driver: no hang, no mutations.
    SetLastError(0);
    detect();
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(!reg_eq_w(HKEY_CURRENT_USER, ie_main, L"ShowedCheckBrowser", G_RRF_RT_REG_SZ, L"Yes"));
    CHECK(!reg_eq_w(HKEY_CLASSES_ROOT, L".htm", NULL, G_RRF_RT_REG_SZ, L"htmlfile"));

    // 1b. A hook on another thread must NOT satisfy current-thread hook gating.
    {
        DWORD cur_tid = GetCurrentThreadId();
        DWORD other_tid = (cur_tid == 0xFFFFFFFFu) ? 1u : (cur_tid + 1u);
        HHOOK foreign_hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)driver_hook, NULL, other_tid);
        CHECK(foreign_hhk != NULL);
        SetLastError(0);
        detect();
        CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
        CHECK(!reg_eq_w(HKEY_CURRENT_USER, ie_main, L"ShowedCheckBrowser", G_RRF_RT_REG_SZ, L"Yes"));
        CHECK(!reg_eq_w(HKEY_CLASSES_ROOT, L".htm", NULL, G_RRF_RT_REG_SZ, L"htmlfile"));
        CHECK(pUnhookWindowsHookEx(foreign_hhk));
    }

    // Install thread-local WH_CALLWNDPROC driver to click the real modal dialog.
    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)driver_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    // 2. Check_Associations="No" short-circuits before IsIEDefaultBrowser / modal dialog.
    CHECK(set_reg_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                     HKEY_CURRENT_USER, ie_main, L"Check_Associations", L"No"));
    g_mode = MODE_FIRST_RUN_CLICK_NO;
    g_shown_count = 0;
    detect();
    CHECK(g_shown_count == 0);
    CHECK(!reg_eq_w(HKEY_CURRENT_USER, ie_main, L"ShowedCheckBrowser", G_RRF_RT_REG_SZ, L"Yes"));
    {
        HKEY hk = NULL;
        CHECK(pRegCreateKeyExW(HKEY_CURRENT_USER, ie_main, 0, NULL, REG_OPTION_NON_VOLATILE,
                               KEY_ALL_ACCESS, NULL, &hk, NULL) == ERROR_SUCCESS);
        CHECK(pRegDeleteValueW(hk, L"Check_Associations") == ERROR_SUCCESS);
        CHECK(pRegCloseKey(hk) == ERROR_SUCCESS);
    }

    // 3. First run (ShowedCheckBrowser absent): checkbox 0x1161 starts unchecked,
    // ShowedCheckBrowser="Yes" is persisted during WM_INITDIALOG, and clicking IDNO
    // writes Check_Associations="No" without installing associations.
    g_mode = MODE_FIRST_RUN_CLICK_NO;
    g_shown_count = 0;
    g_initial_check = -1;
    g_showed_seen_in_dialog = FALSE;
    g_mmi_matched = FALSE;
    detect();
    CHECK(g_shown_count == 1);
    CHECK(g_initial_check == 0);
    CHECK(g_showed_seen_in_dialog);
    CHECK(g_mmi_matched);
    CHECK(reg_eq_w(HKEY_CURRENT_USER, ie_main, L"ShowedCheckBrowser", G_RRF_RT_REG_SZ, L"Yes"));
    CHECK(reg_eq_w(HKEY_CURRENT_USER, ie_main, L"Check_Associations", G_RRF_RT_REG_SZ, L"No"));
    CHECK(reg_eq_w(HKEY_CURRENT_USER, start_menu, NULL, G_RRF_RT_REG_SZ, L"OtherBrowser"));
    CHECK(!reg_eq_w(HKEY_CLASSES_ROOT, L".htm", NULL, G_RRF_RT_REG_SZ, L"htmlfile"));

    // 3b. Direct EndDialog(hdlg, IDYES) bypass must be rejected without installing associations.
    CHECK(set_reg_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                     HKEY_CURRENT_USER, ie_main, L"Check_Associations", L"Yes"));
    g_mode = MODE_SPOOF_ENDDIALOG_YES;
    g_shown_count = 0;
    SetLastError(0u);
    detect();
    CHECK(g_shown_count == 1);
    CHECK(GetLastError() == G_ERROR_INVALID_DATA);
    CHECK(reg_eq_w(HKEY_CURRENT_USER, start_menu, NULL, G_RRF_RT_REG_SZ, L"OtherBrowser"));
    CHECK(!reg_eq_w(HKEY_CLASSES_ROOT, L".htm", NULL, G_RRF_RT_REG_SZ, L"htmlfile"));

    // 3c. Same-thread reentry returns ERROR_BUSY, and forged WM_COMMANDs are ignored.
    g_mode = MODE_FORGED_CMD_AND_REENTRY_NO;
    g_shown_count = 0;
    g_hook_reentry_err = 0u;
    detect();
    CHECK(g_shown_count == 1);
    CHECK(g_hook_reentry_err == G_ERROR_BUSY);
    CHECK(reg_eq_w(HKEY_CURRENT_USER, start_menu, NULL, G_RRF_RT_REG_SZ, L"OtherBrowser"));
    CHECK(!reg_eq_w(HKEY_CLASSES_ROOT, L".htm", NULL, G_RRF_RT_REG_SZ, L"htmlfile"));

    // 4. Subsequent run with ShowedCheckBrowser="Yes" and Check_Associations="Yes":
    // seed App Paths + custom mailto handler; checkbox starts checked, user toggles
    // it off and back on via BM_CLICK, then clicks IDYES via BM_CLICK.
    CHECK(set_reg_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                     HKEY_CURRENT_USER, ie_main, L"Check_Associations", L"Yes"));
    CHECK(set_reg_sz(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE,
        L"Software\\Wow6432Node\\Microsoft\\Windows\\CurrentVersion\\App Paths\\IEXPLORE.EXE",
        NULL, ie_wow64_path
    ));
    CHECK(set_reg_sz(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_LOCAL_MACHINE,
        L"Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\IEXPLORE.EXE",
        NULL, ie_native_path
    ));
    CHECK(set_reg_sz(
        pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
        HKEY_CLASSES_ROOT, L"mailto\\shell\\open\\command", NULL, L"C:\\Mail\\custom.exe %1"
    ));

    g_mode = MODE_TOGGLE_AND_CLICK_YES;
    g_shown_count = 0;
    g_initial_check = -1;
    g_after_toggle_1 = -1;
    g_after_toggle_2 = -1;
    g_setting_change_hits = 0;
    g_setting_view_ok = FALSE;
    g_setting_free_rejected = FALSE;
    g_setting_reentry_err = 0u;
    detect();
    CHECK(g_shown_count == 1);
    CHECK(g_initial_check == 1);
    CHECK(g_after_toggle_1 == 0);
    CHECK(g_after_toggle_2 == 1);
    CHECK(reg_eq_w(HKEY_CURRENT_USER, ie_main, L"Check_Associations", G_RRF_RT_REG_SZ, L"Yes"));

    // Verify installed retail registry tables and HTReg_* outputs.
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L".htm", NULL, G_RRF_RT_REG_SZ, L"htmlfile"));
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L".htm", L"Content Type", G_RRF_RT_REG_SZ, L"text/html"));
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L".html", NULL, G_RRF_RT_REG_SZ, L"htmlfile"));
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L".url", NULL, G_RRF_RT_REG_SZ, L"InternetShortcut"));
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L"InternetShortcut", NULL, G_RRF_RT_REG_SZ, L"Internet Shortcut"));
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L"http", NULL, G_RRF_RT_REG_SZ, L"URL:HyperText Transfer Protocol"));
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L"http\\DefaultIcon", NULL,
                   G_RRF_RT_REG_EXPAND_SZ | G_RRF_NOEXPAND, L"%SystemRoot%\\system32\\url.dll,0"));
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L"http\\shell\\open\\command", NULL, G_RRF_RT_REG_SZ, ie_http_cmd));
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L"htmlfile\\DefaultIcon", NULL, G_RRF_RT_REG_SZ,
                   L"C:\\Program Files (x86)\\Internet Explorer\\iexplore.exe,1"));
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L"mhtmlfile\\DefaultIcon", NULL, G_RRF_RT_REG_SZ,
                   L"C:\\Program Files (x86)\\Internet Explorer\\iexplore.exe,22"));
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT,
                   L"CLSID\\{0002DF01-0000-0000-C000-000000000046}\\LocalServer32",
                   NULL, G_RRF_RT_REG_SZ, ie_native_cmd));
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L"telnet\\shell\\open\\command", NULL, G_RRF_RT_REG_SZ,
                   L"rundll32.exe url.dll,TelnetProtocolHandler %l"));
    // HTRF_CHECKEXISTONLY (0x02) preserved custom mailto handler.
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L"mailto\\shell\\open\\command", NULL, G_RRF_RT_REG_SZ,
                   L"C:\\Mail\\custom.exe %1"));
    {
        DWORD edit_flags = 0, cb = sizeof(edit_flags);
        CHECK(pRegGetValueW(HKEY_CLASSES_ROOT, L"http", L"EditFlags", G_RRF_RT_REG_DWORD,
                            NULL, &edit_flags, &cb) == ERROR_SUCCESS);
        CHECK(edit_flags == 2u);
    }

    // InstallAfterConfirmation wrote HKLM StartMenuInternet, cleared HKCU default, and broadcast.
    CHECK(reg_eq_w(HKEY_LOCAL_MACHINE, start_menu, NULL, G_RRF_RT_REG_SZ, L"IEXPLORE.EXE"));
    {
        WCHAR buf[64];
        DWORD cb = sizeof(buf);
        CHECK(pRegGetValueW(HKEY_CURRENT_USER, start_menu, NULL, G_RRF_RT_REG_SZ,
                            NULL, buf, &cb) == ERROR_FILE_NOT_FOUND);
    }
    CHECK(g_setting_change_hits >= 1);
    CHECK(g_setting_view_ok);
    CHECK(g_setting_free_rejected);
    CHECK(g_setting_reentry_err == G_ERROR_BUSY);

    // Actual positive guest registry consumers: AssocQueryStringW and shdocvw!#191.
    CHECK(assoc_eq_w(pAssocQueryStringW, G_ASSOCSTR_COMMAND, L"http", L"open", ie_http_cmd));
    CHECK(assoc_eq_w(pAssocQueryStringW, G_ASSOCSTR_COMMAND, L".htm", NULL, ie_htm_cmd));
    CHECK(assoc_eq_w(pAssocQueryStringW, G_ASSOCSTR_FRIENDLYDOCNAME, L".url", NULL, L"Internet Shortcut"));
    CHECK(assoc_eq_w(pAssocQueryStringW, G_ASSOCSTR_DDEAPPLICATION, L"http", L"open", L"IExplore"));
    CHECK(assoc_eq_w(pAssocQueryStringW, G_ASSOCSTR_DDETOPIC, L"http", L"open", L"WWW_OpenURL"));
    CHECK(assoc_eq_w(pAssocQueryStringW, G_ASSOCSTR_CONTENTTYPE, L".htm", NULL, L"text/html"));
    CHECK(pSHIsRegisteredClient(L"StartMenuInternet") == TRUE);

    // 5. Already default browser -> subsequent call must not show modal dialog.
    g_mode = MODE_FIRST_RUN_CLICK_NO;
    g_shown_count = 0;
    detect();
    CHECK(g_shown_count == 0);

    // 6. migicons.exe NT5 upgrade: treated as default browser (no prompt) and repaired.
    CHECK(set_reg_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                     HKEY_CLASSES_ROOT, L"InternetShortcut\\DefaultIcon", NULL,
                     L"C:\\Windows\\migicons.exe,0"));
    g_mode = MODE_FIRST_RUN_CLICK_NO;
    g_shown_count = 0;
    detect();
    CHECK(g_shown_count == 0);
    CHECK(reg_eq_w(HKEY_CLASSES_ROOT, L"InternetShortcut\\DefaultIcon", NULL,
                   G_RRF_RT_REG_EXPAND_SZ | G_RRF_NOEXPAND, L"%SystemRoot%\\system32\\url.dll,0"));

    // 7. Tampering a checked command re-triggers prompt; unchecking 0x1161 + IDYES
    // repairs the command and persists Check_Associations="No".
    CHECK(set_reg_sz(pRegCreateKeyExW, pRegSetValueExW, pRegCloseKey,
                     HKEY_CLASSES_ROOT, L"http\\shell\\open\\command", NULL,
                     L"C:\\Other\\browser.exe %1"));
    g_mode = MODE_UNCHECK_AND_CLICK_YES;
    g_shown_count = 0;
    g_initial_check = -1;
    g_after_toggle_1 = -1;
    detect();
    CHECK(g_shown_count == 1);
    CHECK(g_initial_check == 1);
    CHECK(g_after_toggle_1 == 0);
    CHECK(reg_eq_w(HKEY_CURRENT_USER, ie_main, L"Check_Associations", G_RRF_RT_REG_SZ, L"No"));
    CHECK(assoc_eq_w(pAssocQueryStringW, G_ASSOCSTR_COMMAND, L"http", L"open", ie_http_cmd));

    // Cleanup hooks, windows, and registry overrides.
    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(hlisten));
    CHECK(pUnregisterClassW(cls_name, NULL));

    CHECK(pRegOverridePredefKey(HKEY_CLASSES_ROOT, NULL) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER, NULL) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(sb_hkcr) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(sb_hkcu) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(sb_hklm) == ERROR_SUCCESS);
    CHECK(pRegDeleteTreeW(HKEY_CURRENT_USER, sandbox_root_name) == ERROR_SUCCESS);

    puts("PASS zero_assoc450");
    return 0;
}
