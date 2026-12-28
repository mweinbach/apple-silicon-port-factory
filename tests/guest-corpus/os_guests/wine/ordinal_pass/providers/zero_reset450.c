// Dynamic Win64 guest test for verified historical WS03 SP2 x64 shdocvw.dll
// private ordinal-only (-noname) export #223 (ResetWebSettings).
//
// Retail PE/PDB evidence:
// - WS03 SP2 QFE x64 shdocvw.dll 6.00.3790.5662 (KB3065822, PDB
//   F9D86C68FE0C4F86A53FCE957B1E68F62):
//   - #223 ResetWebSettings_IeframeProxy (RVA 0x7c330) -> ResetWebSettings
//     (RVA 0xbf410):
//     HRESULT WINAPI ResetWebSettings(HWND hwnd, BOOL *pfChangedHomePage)
//   - Modal dialog 0x6005 with ResetWebSettingsDlgProc (RVA 0xbf2a0),
//     checkbox 0x6006 ("Also reset my home page", checked in WM_INITDIALOG),
//     IDYES (6), IDNO (7), IDCANCEL (2), WM_CLOSE.
//   - ResetWebSettingsHelper (RVA 0xbf060): applies <WinDir>\inf\iereset.inf
//     [RestoreBrowserSettings] and (when 0x6006 checked) [RestoreHomePage],
//     restricted to benign local IE registry settings with positive readback
//     verification (never accepts missing/untrusted/no-op INF).
//   - Genuine modal completion/error confirmation box (MLShellMessageBox
//     0x7a720, IDOK): never fake-dismissed; validates *changed and owner HWND
//     generation across dialogs.
//
// Strictly guest-local; cleans up all temporary files, registry keys, hooks,
// windows, and virtual allocations.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define G_ERROR_INVALID_DATA                     13u
#define G_ERROR_BUSY                             170u
#define G_ERROR_NOACCESS                         998u
#define G_ERROR_INVALID_WINDOW_HANDLE            1400u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_S_OK                                   ((HRESULT)0x00000000u)
#define G_S_FALSE                                ((HRESULT)0x00000001u)
#define G_E_POINTER                              ((HRESULT)0x80004003u)
#define G_E_FAIL                                 ((HRESULT)0x80004005u)
#define G_HR_INVALID_DATA                        ((HRESULT)0x8007000Du)
#define G_HR_BUSY                                ((HRESULT)0x800700AAu)
#define G_HR_INVALID_HWND                        ((HRESULT)0x80070578u)
#define G_HR_REQUIRES_INTERACTIVE                ((HRESULT)0x800705B3u)

#define G_WH_CALLWNDPROC                         4
#define G_WM_DESTROY                             0x0002u
#define G_WM_CLOSE                               0x0010u
#define G_WM_WINDOWPOSCHANGED                    0x0047u
#define G_BM_GETCHECK                            0x00F0u
#define G_BM_SETCHECK                            0x00F1u
#define G_BM_CLICK                               0x00F5u
#define G_WM_COMMAND                             0x0111u

#define G_IDOK                                   1
#define G_IDCANCEL                               2
#define G_IDYES                                  6
#define G_IDNO                                   7
#define G_IDC_RESET_HOME                         0x6006
#define G_BST_UNCHECKED                          0u
#define G_BST_CHECKED                            1u

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT Win64 size");

typedef HRESULT (WINAPI *fn_ResetWebSettings)(HWND, BOOL *);
typedef BOOL    (WINAPI *fn_IsResetWebSettingsRequired)(void);

typedef ATOM    (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowVisible)(HWND);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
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
typedef LONG    (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG    (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG    (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG    (WINAPI *fn_RegCloseKey)(HKEY);

static fn_ResetWebSettings    g_ResetWebSettings;
static fn_DefWindowProcW      g_DefWindowProcW;
static fn_DestroyWindow       g_DestroyWindow;
static fn_IsWindowVisible     g_IsWindowVisible;
static fn_IsWindowEnabled     g_IsWindowEnabled;
static fn_UnhookWindowsHookEx g_UnhookWindowsHookEx;
static fn_CallNextHookEx      g_CallNextHookEx;
static fn_GetDlgItem          g_GetDlgItem;
static fn_EnableWindow        g_EnableWindow;
static fn_EndDialog           g_EndDialog;
static fn_PostMessageW        g_PostMessageW;
static fn_SendMessageW        g_SendMessageW;

static fn_RegCreateKeyExW     g_RegCreateKeyExW;
static fn_RegOpenKeyExW       g_RegOpenKeyExW;
static fn_RegSetValueExW      g_RegSetValueExW;
static fn_RegQueryValueExW    g_RegQueryValueExW;
static fn_RegDeleteValueW     g_RegDeleteValueW;
static fn_RegDeleteTreeW      g_RegDeleteTreeW;
static fn_RegCloseKey         g_RegCloseKey;

static LRESULT CALLBACK owner_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

enum {
    MODE_NONE = 0,
    MODE_ACCEPT_DEFAULT = 1,
    MODE_ACCEPT_UNCHECKED = 2,
    MODE_DECLINE_NO = 3,
    MODE_DECLINE_CLOSE = 4,
    MODE_DECLINE_CANCEL = 5,
    MODE_PROTECT_OUTPUT_THEN_YES = 6,
    MODE_DESTROY_OWNER_BEFORE_YES = 7,
    MODE_DESTROY_OWNER_ON_DLG1_DESTROY = 8,
    MODE_UNHOOK_BEFORE_CONFIRM = 9,
    MODE_SPOOF_ENDDIALOG_2 = 10,
    MODE_SPOOF_ENDDIALOG_YES = 11,
    MODE_FORGED_CMD_AND_REENTRY_NO = 12,
};

static int     g_mode = MODE_NONE;
static HWND    g_watch_owner = NULL;
static HWND    g_dlg1_hwnd = NULL;
static HWND    g_dlg2_hwnd = NULL;
static int     g_dlg1_count = 0;
static int     g_dlg2_count = 0;
static BOOL    g_owner_disabled_in_dlg1 = FALSE;
static BOOL    g_owner_disabled_in_dlg2 = FALSE;
static DWORD   g_initial_chk_state = 0xFFFFFFFFu;
static DWORD   g_after_uncheck_state = 0xFFFFFFFFu;
static void   *g_protect_page = NULL;
static HWND    g_destroy_target = NULL;
static HHOOK   g_active_hook = NULL;
static HRESULT g_reentry_hr = 0;
static BOOL    g_reentry_changed_out = FALSE;

static void reset_driver(int mode, HWND watch_owner) {
    g_mode = mode;
    g_watch_owner = watch_owner;
    g_dlg1_hwnd = NULL;
    g_dlg2_hwnd = NULL;
    g_dlg1_count = 0;
    g_dlg2_count = 0;
    g_owner_disabled_in_dlg1 = FALSE;
    g_owner_disabled_in_dlg2 = FALSE;
    g_initial_chk_state = 0xFFFFFFFFu;
    g_after_uncheck_state = 0xFFFFFFFFu;
    g_protect_page = NULL;
    g_destroy_target = NULL;
    g_reentry_hr = 0;
    g_reentry_changed_out = FALSE;
}

static LRESULT CALLBACK driver_hook(int code, WPARAM wp, LPARAM lp) {
    if (code >= 0 && lp != 0) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lp;
        if (cwp->message == G_WM_WINDOWPOSCHANGED && g_IsWindowVisible(cwp->hwnd)) {
            HWND hdlg = cwp->hwnd;
            HWND hchk = g_GetDlgItem(hdlg, G_IDC_RESET_HOME);
            HWND hyes = g_GetDlgItem(hdlg, G_IDYES);
            HWND hno  = g_GetDlgItem(hdlg, G_IDNO);
            HWND hok  = g_GetDlgItem(hdlg, G_IDOK);

            if (hchk != NULL && hyes != NULL && hno != NULL && hdlg != g_dlg1_hwnd) {
                g_dlg1_hwnd = hdlg;
                g_dlg1_count++;
                if (g_watch_owner != NULL) {
                    g_owner_disabled_in_dlg1 = !g_IsWindowEnabled(g_watch_owner);
                }
                g_initial_chk_state = (DWORD)g_SendMessageW(hchk, G_BM_GETCHECK, 0, 0);

                if (g_mode == MODE_ACCEPT_DEFAULT) {
                    g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_ACCEPT_UNCHECKED) {
                    g_SendMessageW(hchk, G_BM_SETCHECK, (WPARAM)G_BST_UNCHECKED, 0);
                    g_after_uncheck_state = (DWORD)g_SendMessageW(hchk, G_BM_GETCHECK, 0, 0);
                    g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_DECLINE_NO) {
                    g_PostMessageW(hno, G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_DECLINE_CLOSE) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else if (g_mode == MODE_DECLINE_CANCEL) {
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDCANCEL, 0);
                } else if (g_mode == MODE_PROTECT_OUTPUT_THEN_YES) {
                    DWORD old_prot = 0u;
                    if (g_protect_page != NULL) {
                        VirtualProtect(g_protect_page, PAGE_STRIDE, PAGE_READONLY, &old_prot);
                    }
                    g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_DESTROY_OWNER_BEFORE_YES) {
                    if (g_destroy_target != NULL) {
                        g_DestroyWindow(g_destroy_target);
                        g_destroy_target = NULL;
                    }
                    g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_DESTROY_OWNER_ON_DLG1_DESTROY) {
                    g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_UNHOOK_BEFORE_CONFIRM) {
                    g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                    if (g_active_hook != NULL) {
                        HHOOK old_hk = g_active_hook;
                        g_active_hook = NULL;
                        g_UnhookWindowsHookEx(old_hk);
                    }
                } else if (g_mode == MODE_SPOOF_ENDDIALOG_2) {
                    g_EndDialog(hdlg, 2);
                } else if (g_mode == MODE_SPOOF_ENDDIALOG_YES) {
                    g_EndDialog(hdlg, G_IDYES);
                } else if (g_mode == MODE_FORGED_CMD_AND_REENTRY_NO) {
                    BOOL nested_changed = TRUE;
                    g_reentry_hr = g_ResetWebSettings(g_watch_owner, &nested_changed);
                    g_reentry_changed_out = nested_changed;
                    // Forged WM_COMMANDs must be ignored without mutating state.
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDYES, 0);
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDYES, (LPARAM)(uintptr_t)hno);
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)((1u << 16) | (unsigned)G_IDYES), (LPARAM)(uintptr_t)hyes);
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDCANCEL, (LPARAM)(uintptr_t)hno);
                    g_EnableWindow(hyes, FALSE);
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDYES, (LPARAM)(uintptr_t)hyes);
                    g_PostMessageW(hno, G_BM_CLICK, 0, 0);
                }
            } else if (hchk == NULL && hyes == NULL && hok != NULL && hdlg != g_dlg2_hwnd) {
                g_dlg2_hwnd = hdlg;
                g_dlg2_count++;
                if (g_watch_owner != NULL) {
                    g_owner_disabled_in_dlg2 = !g_IsWindowEnabled(g_watch_owner);
                }
                g_PostMessageW(hok, G_BM_CLICK, 0, 0);
            }
        } else if (cwp->message == G_WM_DESTROY && cwp->hwnd == g_dlg1_hwnd) {
            if (g_mode == MODE_DESTROY_OWNER_ON_DLG1_DESTROY && g_destroy_target != NULL) {
                HWND victim = g_destroy_target;
                g_destroy_target = NULL;
                g_DestroyWindow(victim);
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wp, lp);
}

static BOOL set_reg_sz(HKEY root, LPCWSTR subkey, LPCWSTR name, LPCWSTR val) {
    HKEY hk = NULL;
    DWORD disp = 0u;
    if (g_RegCreateKeyExW(root, subkey, 0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &hk, &disp)
        != ERROR_SUCCESS || !hk) {
        return FALSE;
    }
    DWORD cb = (DWORD)((wcslen(val) + 1u) * sizeof(WCHAR));
    LONG rc = g_RegSetValueExW(hk, name, 0u, REG_SZ, (const BYTE *)val, cb);
    g_RegCloseKey(hk);
    return rc == ERROR_SUCCESS;
}

static BOOL set_reg_dw(HKEY root, LPCWSTR subkey, LPCWSTR name, DWORD val) {
    HKEY hk = NULL;
    DWORD disp = 0u;
    if (g_RegCreateKeyExW(root, subkey, 0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &hk, &disp)
        != ERROR_SUCCESS || !hk) {
        return FALSE;
    }
    LONG rc = g_RegSetValueExW(hk, name, 0u, REG_DWORD, (const BYTE *)&val, sizeof(DWORD));
    g_RegCloseKey(hk);
    return rc == ERROR_SUCCESS;
}

static BOOL get_reg_sz(HKEY root, LPCWSTR subkey, LPCWSTR name, WCHAR *out, DWORD cch) {
    HKEY hk = NULL;
    if (g_RegOpenKeyExW(root, subkey, 0u, KEY_READ, &hk) != ERROR_SUCCESS || !hk) {
        return FALSE;
    }
    DWORD ty = 0u;
    DWORD cb = cch * (DWORD)sizeof(WCHAR);
    LONG rc = g_RegQueryValueExW(hk, name, NULL, &ty, (LPBYTE)out, &cb);
    g_RegCloseKey(hk);
    if (rc != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) || cb < sizeof(WCHAR)) {
        return FALSE;
    }
    DWORD n = cb / (DWORD)sizeof(WCHAR);
    if (n >= cch) n = cch - 1u;
    out[n] = 0;
    return TRUE;
}

static BOOL get_reg_dw(HKEY root, LPCWSTR subkey, LPCWSTR name, DWORD *out) {
    HKEY hk = NULL;
    if (g_RegOpenKeyExW(root, subkey, 0u, KEY_READ, &hk) != ERROR_SUCCESS || !hk) {
        return FALSE;
    }
    DWORD ty = 0u;
    DWORD cb = sizeof(DWORD);
    LONG rc = g_RegQueryValueExW(hk, name, NULL, &ty, (LPBYTE)out, &cb);
    g_RegCloseKey(hk);
    return rc == ERROR_SUCCESS && ty == REG_DWORD && cb == sizeof(DWORD);
}

static void del_reg_val(HKEY root, LPCWSTR subkey, LPCWSTR name) {
    HKEY hk = NULL;
    if (g_RegOpenKeyExW(root, subkey, 0u, KEY_ALL_ACCESS, &hk) == ERROR_SUCCESS && hk) {
        g_RegDeleteValueW(hk, name);
        g_RegCloseKey(hk);
    }
}

static BOOL write_guest_file(LPCWSTR path, const char *text) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0u, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD len = (DWORD)strlen(text);
    DWORD written = 0u;
    BOOL ok = WriteFile(h, text, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static const WCHAR kIeMain[]    = L"Software\\Microsoft\\Internet Explorer\\Main";
static const WCHAR kIeSearch[]  = L"Software\\Microsoft\\Internet Explorer\\Search";
static const WCHAR kIeChild[]   = L"Software\\Microsoft\\Internet Explorer\\SearchUrl\\Zero450Tmp";
static const WCHAR kRunKey[]    = L"Software\\Microsoft\\Windows\\CurrentVersion\\Run";

static const char kValidInf[] =
    "[Version]\r\n"
    "Signature=\"$CHICAGO$\"\r\n"
    "AdvancedINF=2.5\r\n"
    "\r\n"
    "[RestoreBrowserSettings]\r\n"
    "AddReg=AddReg.Browser\r\n"
    "DelReg=DelReg.Browser\r\n"
    "\r\n"
    "[RestoreHomePage]\r\n"
    "AddReg=AddReg.Home\r\n"
    "\r\n"
    "[AddReg.Browser]\r\n"
    "HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\",0,\"%SEARCH_PAGE_URL%\"\r\n"
    "HKLM,\"Software\\Microsoft\\Internet Explorer\\Search\",\"SearchAssistant\",0,\"%SEARCH_ASSIST_URL%\"\r\n"
    "HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Use Custom Search URL\",0x00010001,0\r\n"
    "\r\n"
    "[DelReg.Browser]\r\n"
    "HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Zero450Hijack\"\r\n"
    "HKCU,\"Software\\Microsoft\\Internet Explorer\\SearchUrl\\Zero450Tmp\"\r\n"
    "\r\n"
    "[AddReg.Home]\r\n"
    "HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Start Page\",0,\"%START_PAGE_URL%\"\r\n"
    "HKLM,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Default_Page_URL\",0,\"%START_PAGE_URL%\"\r\n"
    "\r\n"
    "[Strings]\r\n"
    "START_PAGE_URL=\"http://home.zero450.invalid/\"\r\n"
    "SEARCH_PAGE_URL=\"http://search.zero450.invalid/\"\r\n"
    "SEARCH_ASSIST_URL=\"http://assist.zero450.invalid/\"\r\n";

static BOOL seed_dirty_ie_settings(void) {
    return set_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Search Page", L"http://dirty-search.invalid/")
        && set_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Start Page", L"http://dirty-home.invalid/")
        && set_reg_sz(HKEY_LOCAL_MACHINE, kIeMain, L"Default_Page_URL", L"http://dirty-default.invalid/")
        && set_reg_sz(HKEY_LOCAL_MACHINE, kIeSearch, L"SearchAssistant", L"http://dirty-assist.invalid/")
        && set_reg_dw(HKEY_CURRENT_USER, kIeMain, L"Use Custom Search URL", 1u)
        && set_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Zero450Hijack", L"bad-entry")
        && set_reg_sz(HKEY_CURRENT_USER, kIeChild, L"Provider", L"hijacked");
}

static void cleanup_ie_settings(void) {
    del_reg_val(HKEY_CURRENT_USER, kIeMain, L"Search Page");
    del_reg_val(HKEY_CURRENT_USER, kIeMain, L"Start Page");
    del_reg_val(HKEY_CURRENT_USER, kIeMain, L"Use Custom Search URL");
    del_reg_val(HKEY_CURRENT_USER, kIeMain, L"Zero450Hijack");
    del_reg_val(HKEY_CURRENT_USER, kIeMain, L"Zero450NoClobberNew");
    del_reg_val(HKEY_LOCAL_MACHINE, kIeMain, L"Default_Page_URL");
    del_reg_val(HKEY_LOCAL_MACHINE, kIeSearch, L"SearchAssistant");
    del_reg_val(HKEY_CURRENT_USER, kRunKey, L"Zero450Evil");
    g_RegDeleteTreeW(HKEY_CURRENT_USER, kIeChild);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE shd = LoadLibraryW(L"shdocvw.dll");
    CHECK(k32 && u32 && adv && shd);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32)
          && is_port_builtin(adv) && is_port_builtin(shd));

    // 0. Private ordinal-only (-noname) identity for shdocvw #223 and #224.
    fn_ResetWebSettings pReset =
        (fn_ResetWebSettings)(void *)GetProcAddress(shd, MAKEINTRESOURCEA(223));
    CHECK(pReset != NULL);
    CHECK(GetProcAddress(shd, "ResetWebSettings") == NULL);
    CHECK(GetProcAddress(shd, "#223") == NULL);

    fn_IsResetWebSettingsRequired pIsResetReq =
        (fn_IsResetWebSettingsRequired)(void *)GetProcAddress(shd, MAKEINTRESOURCEA(224));
    CHECK(pIsResetReq != NULL);

    GET(u32, fn_RegisterClassExW, RegisterClassExW);
    GET(u32, fn_UnregisterClassW, UnregisterClassW);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_DefWindowProcW, DefWindowProcW);
    GET(u32, fn_IsWindowVisible, IsWindowVisible);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_EnableWindow, EnableWindow);
    GET(u32, fn_EndDialog, EndDialog);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_SendMessageW, SendMessageW);

    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegOpenKeyExW, RegOpenKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegQueryValueExW, RegQueryValueExW);
    GET(adv, fn_RegDeleteValueW, RegDeleteValueW);
    GET(adv, fn_RegDeleteTreeW, RegDeleteTreeW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    g_ResetWebSettings    = pReset;
    g_DefWindowProcW      = pDefWindowProcW;
    g_DestroyWindow       = pDestroyWindow;
    g_IsWindowVisible     = pIsWindowVisible;
    g_IsWindowEnabled     = pIsWindowEnabled;
    g_UnhookWindowsHookEx = pUnhookWindowsHookEx;
    g_CallNextHookEx      = pCallNextHookEx;
    g_GetDlgItem          = pGetDlgItem;
    g_EnableWindow        = pEnableWindow;
    g_EndDialog           = pEndDialog;
    g_PostMessageW        = pPostMessageW;
    g_SendMessageW        = pSendMessageW;

    g_RegCreateKeyExW     = pRegCreateKeyExW;
    g_RegOpenKeyExW       = pRegOpenKeyExW;
    g_RegSetValueExW      = pRegSetValueExW;
    g_RegQueryValueExW    = pRegQueryValueExW;
    g_RegDeleteValueW     = pRegDeleteValueW;
    g_RegDeleteTreeW      = pRegDeleteTreeW;
    g_RegCloseKey         = pRegCloseKey;

    // Resolve guest <WinDir>\inf\iereset.inf.
    WCHAR win_dir[MAX_PATH];
    WCHAR inf_dir[MAX_PATH];
    WCHAR inf_path[MAX_PATH];
    DWORD wlen = GetWindowsDirectoryW(win_dir, MAX_PATH);
    CHECK(wlen > 0u && wlen + 32u < MAX_PATH);
    wcscpy(inf_dir, win_dir);
    wcscat(inf_dir, L"\\inf");
    wcscpy(inf_path, inf_dir);
    wcscat(inf_path, L"\\iereset.inf");
    CreateDirectoryW(win_dir, NULL);
    CreateDirectoryW(inf_dir, NULL);

    // Create owner window class and main owner window.
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = owner_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroReset450OwnerCls";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND owner = pCreateWindowExW(
        0u, wc.lpszClassName, L"ZeroReset450Owner", WS_POPUP | WS_VISIBLE,
        0, 0, 200, 100, NULL, NULL, wc.hInstance, NULL);
    CHECK(owner != NULL);

    // Guard-page allocation with Apple Silicon 16 KB page stride.
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 3u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    BYTE *ro_page = pages + PAGE_STRIDE * 2u;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // Prepare valid guest INF & dirty registry values for invalid/headless checks.
    cleanup_ie_settings();
    CHECK(write_guest_file(inf_path, kValidInf));
    CHECK(seed_dirty_ie_settings());

    // 1. Invalid inputs (owner + guard/unwritable output pointers) — zero UI, zero mutation.
    BOOL changed = 0x55;
    SetLastError(0u);
    CHECK(pReset((HWND)(uintptr_t)0xDEADBEEFu, &changed) == G_HR_INVALID_HWND);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    HWND dead_owner = pCreateWindowExW(
        0u, wc.lpszClassName, L"ZeroReset450Dead", WS_POPUP,
        0, 0, 80, 40, NULL, NULL, wc.hInstance, NULL);
    CHECK(dead_owner != NULL);
    CHECK(pDestroyWindow(dead_owner));
    SetLastError(0u);
    CHECK(pReset(dead_owner, &changed) == G_HR_INVALID_HWND);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0u);
    CHECK(pReset(owner, (BOOL *)(void *)guard) == G_E_POINTER);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    SetLastError(0u);
    CHECK(pReset(owner, (BOOL *)(void *)(guard - 2u)) == G_E_POINTER);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    SetLastError(0u);
    CHECK(pReset(owner, (BOOL *)(void *)ro_page) == G_E_POINTER);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    SetLastError(0u);
    CHECK(pReset(owner, (BOOL *)(uintptr_t)0x100u) == G_E_POINTER);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    // 2. Headless refusal (no interactive GUI and no guest hook driver).
    changed = 0x77;
    SetLastError(0u);
    CHECK(pReset(owner, &changed) == G_HR_REQUIRES_INTERACTIVE);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(changed == FALSE);

    changed = 0x77;
    SetLastError(0u);
    CHECK(pReset(NULL, &changed) == G_HR_REQUIRES_INTERACTIVE);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(changed == FALSE);

    // 2b. Hook on another thread must NOT satisfy current-thread hook gating.
    {
        DWORD cur_tid = GetCurrentThreadId();
        DWORD other_tid = (cur_tid == 0xFFFFFFFFu) ? 1u : (cur_tid + 1u);
        HHOOK foreign_hhk = pSetWindowsHookExW(
            G_WH_CALLWNDPROC, (void *)driver_hook, NULL, other_tid);
        CHECK(foreign_hhk != NULL);
        changed = 0x77;
        SetLastError(0u);
        CHECK(pReset(owner, &changed) == G_HR_REQUIRES_INTERACTIVE);
        CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
        CHECK(changed == FALSE);
        CHECK(pUnhookWindowsHookEx(foreign_hhk));
    }

    WCHAR val_buf[256];
    CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Search Page", val_buf, 256));
    CHECK(wcscmp(val_buf, L"http://dirty-search.invalid/") == 0);

    // Install genuine guest modal driver hook.
    HHOOK hhk = pSetWindowsHookExW(
        G_WH_CALLWNDPROC, (void *)driver_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);
    g_active_hook = hhk;

    // 3. Missing iereset.inf -> Dialog 1 (IDYES) + Dialog 2 error box -> E_FAIL, zero mutation.
    DeleteFileW(inf_path);
    reset_driver(MODE_ACCEPT_DEFAULT, owner);
    changed = TRUE;
    CHECK(pReset(owner, &changed) == G_E_FAIL);
    CHECK(changed == FALSE);
    CHECK(g_dlg1_count == 1 && g_dlg2_count == 1);
    CHECK(g_initial_chk_state == G_BST_CHECKED);
    CHECK(g_owner_disabled_in_dlg1 && g_owner_disabled_in_dlg2);
    CHECK(pIsWindowEnabled(owner));
    CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Search Page", val_buf, 256));
    CHECK(wcscmp(val_buf, L"http://dirty-search.invalid/") == 0);

    // 4. Unsupported/malicious/no-op iereset.inf files -> rejected atomically before any write.
    static const char *kBadInfs[] = {
        // Execution directive forbidden.
        "[RestoreBrowserSettings]\r\nRunPostSetupCommands=Cmds\r\n"
        "[RestoreHomePage]\r\nAddReg=H\r\n[Cmds]\r\ncalc.exe\r\n"
        "[H]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Start Page\",0,\"http://x/\"\r\n",
        // Out-of-IE registry target mixed with valid IE line (must not apply valid line either).
        "[RestoreBrowserSettings]\r\nAddReg=Mix\r\n[RestoreHomePage]\r\nAddReg=H\r\n"
        "[Mix]\r\n"
        "HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\",0,\"http://should-not-write/\"\r\n"
        "HKCU,\"Software\\Microsoft\\Windows\\CurrentVersion\\Run\",\"Zero450Evil\",0,\"calc.exe\"\r\n"
        "[H]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Start Page\",0,\"http://x/\"\r\n",
        // No-op DelReg of absent value (no positive effect -> must fail).
        "[RestoreBrowserSettings]\r\nDelReg=NoOp\r\n[RestoreHomePage]\r\nDelReg=NoOp\r\n"
        "[NoOp]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"DoesNotExist450\"\r\n",
        // Missing [RestoreHomePage] while checkbox 0x6006 is checked (must not apply browser settings).
        "[RestoreBrowserSettings]\r\nAddReg=B\r\n"
        "[B]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\",0,\"http://should-not-write/\"\r\n",
        // Disallowed command-bearing Default HTML Editor subtree.
        "[RestoreBrowserSettings]\r\nAddReg=Ed\r\n[RestoreHomePage]\r\nAddReg=H\r\n"
        "[Ed]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Default HTML Editor\\shell\\edit\\command\",\"\",0,\"notepad.exe\"\r\n"
        "[H]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Start Page\",0,\"http://x/\"\r\n",
        // Invalid KEYONLY combined with value name or NOCLOBBER flag.
        "[RestoreBrowserSettings]\r\nAddReg=K\r\n[RestoreHomePage]\r\nAddReg=H\r\n"
        "[K]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\",0x10\r\n"
        "[H]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Start Page\",0,\"http://x/\"\r\n",
        "[RestoreBrowserSettings]\r\nAddReg=K\r\n[RestoreHomePage]\r\nAddReg=H\r\n"
        "[K]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"\",0x12\r\n"
        "[H]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Start Page\",0,\"http://x/\"\r\n",
        // Invalid DELVAL combined with NOCLOBBER or trailing data field.
        "[RestoreBrowserSettings]\r\nAddReg=D\r\n[RestoreHomePage]\r\nAddReg=H\r\n"
        "[D]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Zero450Hijack\",0x06\r\n"
        "[H]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Start Page\",0,\"http://x/\"\r\n",
        "[RestoreBrowserSettings]\r\nAddReg=D\r\n[RestoreHomePage]\r\nAddReg=H\r\n"
        "[D]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Zero450Hijack\",0x04,\"extra\"\r\n"
        "[H]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Start Page\",0,\"http://x/\"\r\n",
        // FLG_ADDREG_NOCLOBBER only on an already-existing value skips (not writes) -> must fail.
        "[RestoreBrowserSettings]\r\nAddReg=SkipOnly\r\n[RestoreHomePage]\r\nAddReg=H\r\n"
        "[SkipOnly]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\",0x02,\"http://clobber.invalid/\"\r\n"
        "[H]\r\nHKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Start Page\",0,\"http://x/\"\r\n",
    };
    for (size_t i = 0; i < sizeof(kBadInfs) / sizeof(kBadInfs[0]); ++i) {
        CHECK(write_guest_file(inf_path, kBadInfs[i]));
        reset_driver(MODE_ACCEPT_DEFAULT, owner);
        changed = TRUE;
        CHECK(pReset(owner, &changed) == G_E_FAIL);
        CHECK(changed == FALSE);
        CHECK(g_dlg1_count == 1 && g_dlg2_count == 1);
        CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Search Page", val_buf, 256));
        CHECK(wcscmp(val_buf, L"http://dirty-search.invalid/") == 0);
        CHECK(!get_reg_sz(HKEY_CURRENT_USER, kRunKey, L"Zero450Evil", val_buf, 256));
    }

    // 4b. Mixed FLG_ADDREG_NOCLOBBER: skips existing value (preserving it) while writing absent value.
    {
        static const char kNoClobberMixedInf[] =
            "[RestoreBrowserSettings]\r\nAddReg=MixNC\r\n"
            "[MixNC]\r\n"
            "HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Search Page\",0x02,\"http://clobber.invalid/\"\r\n"
            "HKCU,\"Software\\Microsoft\\Internet Explorer\\Main\",\"Zero450NoClobberNew\",0x02,\"http://created-nc.invalid/\"\r\n";
        del_reg_val(HKEY_CURRENT_USER, kIeMain, L"Zero450NoClobberNew");
        CHECK(write_guest_file(inf_path, kNoClobberMixedInf));
        reset_driver(MODE_ACCEPT_UNCHECKED, owner);
        changed = TRUE;
        CHECK(pReset(owner, &changed) == G_S_OK);
        CHECK(changed == FALSE);
        CHECK(g_dlg1_count == 1 && g_dlg2_count == 1);
        CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Search Page", val_buf, 256));
        CHECK(wcscmp(val_buf, L"http://dirty-search.invalid/") == 0);
        CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Zero450NoClobberNew", val_buf, 256));
        CHECK(wcscmp(val_buf, L"http://created-nc.invalid/") == 0);
        del_reg_val(HKEY_CURRENT_USER, kIeMain, L"Zero450NoClobberNew");
    }

    // Restore valid guest iereset.inf.
    CHECK(write_guest_file(inf_path, kValidInf));

    // 4c. Direct EndDialog(2 / IDYES) bypasses must fail without mutating state or showing Dialog 2.
    {
        static const int kSpoofModes[2] = { MODE_SPOOF_ENDDIALOG_2, MODE_SPOOF_ENDDIALOG_YES };
        for (int i = 0; i < 2; ++i) {
            reset_driver(kSpoofModes[i], owner);
            changed = TRUE;
            SetLastError(0u);
            CHECK(pReset(owner, &changed) == G_HR_INVALID_DATA);
            CHECK(GetLastError() == G_ERROR_INVALID_DATA);
            CHECK(changed == FALSE);
            CHECK(g_dlg1_count == 1 && g_dlg2_count == 0);
            CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Search Page", val_buf, 256));
            CHECK(wcscmp(val_buf, L"http://dirty-search.invalid/") == 0);
        }
    }

    // 4d. Same-thread reentry returns ERROR_BUSY and forged WM_COMMANDs are ignored.
    reset_driver(MODE_FORGED_CMD_AND_REENTRY_NO, owner);
    changed = TRUE;
    CHECK(pReset(owner, &changed) == G_S_FALSE);
    CHECK(g_reentry_hr == G_HR_BUSY);
    CHECK(g_reentry_changed_out == TRUE);
    CHECK(changed == FALSE);
    CHECK(g_dlg1_count == 1 && g_dlg2_count == 0);
    CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Search Page", val_buf, 256));
    CHECK(wcscmp(val_buf, L"http://dirty-search.invalid/") == 0);

    // 5. Decline paths (IDNO, WM_CLOSE, IDCANCEL) -> S_FALSE, no Dialog 2, zero mutation.
    static const int kDeclineModes[3] = {
        MODE_DECLINE_NO, MODE_DECLINE_CLOSE, MODE_DECLINE_CANCEL
    };
    for (int i = 0; i < 3; ++i) {
        reset_driver(kDeclineModes[i], owner);
        changed = TRUE;
        CHECK(pReset(owner, &changed) == G_S_FALSE);
        CHECK(changed == FALSE);
        CHECK(g_dlg1_count == 1 && g_dlg2_count == 0);
        CHECK(g_initial_chk_state == G_BST_CHECKED);
        CHECK(g_owner_disabled_in_dlg1);
        CHECK(pIsWindowEnabled(owner));
        CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Search Page", val_buf, 256));
        CHECK(wcscmp(val_buf, L"http://dirty-search.invalid/") == 0);
        CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Start Page", val_buf, 256));
        CHECK(wcscmp(val_buf, L"http://dirty-home.invalid/") == 0);
    }

    // 6. Success with checkbox 0x6006 UNCHECKED -> browser settings reset, home page preserved, *changed == FALSE.
    reset_driver(MODE_ACCEPT_UNCHECKED, owner);
    changed = TRUE;
    CHECK(pReset(owner, &changed) == G_S_OK);
    CHECK(changed == FALSE);
    CHECK(g_dlg1_count == 1 && g_dlg2_count == 1);
    CHECK(g_initial_chk_state == G_BST_CHECKED);
    CHECK(g_after_uncheck_state == G_BST_UNCHECKED);
    CHECK(g_owner_disabled_in_dlg1 && g_owner_disabled_in_dlg2);
    CHECK(pIsWindowEnabled(owner));

    CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Search Page", val_buf, 256));
    CHECK(wcscmp(val_buf, L"http://search.zero450.invalid/") == 0);
    CHECK(get_reg_sz(HKEY_LOCAL_MACHINE, kIeSearch, L"SearchAssistant", val_buf, 256));
    CHECK(wcscmp(val_buf, L"http://assist.zero450.invalid/") == 0);
    DWORD dw_custom = 99u;
    CHECK(get_reg_dw(HKEY_CURRENT_USER, kIeMain, L"Use Custom Search URL", &dw_custom));
    CHECK(dw_custom == 0u);
    CHECK(!get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Zero450Hijack", val_buf, 256));
    CHECK(!get_reg_sz(HKEY_CURRENT_USER, kIeChild, L"Provider", val_buf, 256));
    // Home page keys must remain untouched.
    CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Start Page", val_buf, 256));
    CHECK(wcscmp(val_buf, L"http://dirty-home.invalid/") == 0);
    CHECK(get_reg_sz(HKEY_LOCAL_MACHINE, kIeMain, L"Default_Page_URL", val_buf, 256));
    CHECK(wcscmp(val_buf, L"http://dirty-default.invalid/") == 0);
    CHECK(pIsResetReq() == TRUE);

    // 7. Success with checkbox 0x6006 CHECKED (default) -> both reset, *changed == TRUE, #224 flips to FALSE.
    CHECK(seed_dirty_ie_settings());
    CHECK(pIsResetReq() == TRUE);
    reset_driver(MODE_ACCEPT_DEFAULT, owner);
    changed = FALSE;
    CHECK(pReset(owner, &changed) == G_S_OK);
    CHECK(changed == TRUE);
    CHECK(g_dlg1_count == 1 && g_dlg2_count == 1);
    CHECK(g_initial_chk_state == G_BST_CHECKED);
    CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Search Page", val_buf, 256));
    CHECK(wcscmp(val_buf, L"http://search.zero450.invalid/") == 0);
    CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Start Page", val_buf, 256));
    CHECK(wcscmp(val_buf, L"http://home.zero450.invalid/") == 0);
    CHECK(get_reg_sz(HKEY_LOCAL_MACHINE, kIeMain, L"Default_Page_URL", val_buf, 256));
    CHECK(wcscmp(val_buf, L"http://home.zero450.invalid/") == 0);
    CHECK(pIsResetReq() == FALSE);

    // 7b. NULL optional changed pointer and odd-byte unaligned changed pointer.
    reset_driver(MODE_ACCEPT_DEFAULT, owner);
    CHECK(pReset(owner, NULL) == G_S_OK);
    CHECK(g_dlg1_count == 1 && g_dlg2_count == 1);

    memset(pages, 0, 16u);
    reset_driver(MODE_ACCEPT_DEFAULT, owner);
    CHECK(pReset(owner, (BOOL *)(void *)(pages + 1u)) == G_S_OK);
    CHECK(g_dlg1_count == 1 && g_dlg2_count == 1);
    BOOL odd_val = 0;
    memcpy(&odd_val, pages + 1u, sizeof(BOOL));
    CHECK(odd_val == TRUE);

    // 8. Watch output across Dialog 1: output page made PAGE_READONLY during Dialog 1 before IDYES.
    BYTE *watch_page = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(watch_page != NULL);
    CHECK(seed_dirty_ie_settings());
    reset_driver(MODE_PROTECT_OUTPUT_THEN_YES, owner);
    g_protect_page = watch_page;
    SetLastError(0u);
    CHECK(pReset(owner, (BOOL *)(void *)watch_page) == G_E_POINTER);
    CHECK(GetLastError() == G_ERROR_NOACCESS);
    CHECK(g_dlg1_count == 1 && g_dlg2_count == 0);
    CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Search Page", val_buf, 256));
    CHECK(wcscmp(val_buf, L"http://dirty-search.invalid/") == 0);
    CHECK(VirtualFree(watch_page, 0u, MEM_RELEASE));

    // 9. Watch owner across dialogs:
    // 9a. Owner destroyed during Dialog 1 BEFORE IDYES -> zero mutation, no Dialog 2.
    HWND doomed1 = pCreateWindowExW(
        0u, wc.lpszClassName, L"ZeroReset450Doomed1", WS_POPUP | WS_VISIBLE,
        0, 0, 120, 60, NULL, NULL, wc.hInstance, NULL);
    CHECK(doomed1 != NULL);
    CHECK(seed_dirty_ie_settings());
    reset_driver(MODE_DESTROY_OWNER_BEFORE_YES, doomed1);
    g_destroy_target = doomed1;
    SetLastError(0u);
    CHECK(pReset(doomed1, &changed) == G_HR_INVALID_HWND);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);
    CHECK(g_dlg1_count == 1 && g_dlg2_count == 0);
    CHECK(get_reg_sz(HKEY_CURRENT_USER, kIeMain, L"Search Page", val_buf, 256));
    CHECK(wcscmp(val_buf, L"http://dirty-search.invalid/") == 0);

    // 9b. Owner destroyed during Dialog 1 teardown (after IDYES, before Dialog 2) -> no Dialog 2.
    HWND doomed2 = pCreateWindowExW(
        0u, wc.lpszClassName, L"ZeroReset450Doomed2", WS_POPUP | WS_VISIBLE,
        0, 0, 120, 60, NULL, NULL, wc.hInstance, NULL);
    CHECK(doomed2 != NULL);
    reset_driver(MODE_DESTROY_OWNER_ON_DLG1_DESTROY, doomed2);
    g_destroy_target = doomed2;
    SetLastError(0u);
    CHECK(pReset(doomed2, &changed) == G_HR_INVALID_HWND);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);
    CHECK(g_dlg1_count == 1 && g_dlg2_count == 0);

    // 10. No fake dismissal of confirmation: unhooking after Dialog 1 causes Dialog 2 to refuse (1459).
    reset_driver(MODE_UNHOOK_BEFORE_CONFIRM, owner);
    changed = FALSE;
    SetLastError(0u);
    CHECK(pReset(owner, &changed) == G_HR_REQUIRES_INTERACTIVE);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(g_dlg1_count == 1 && g_dlg2_count == 0);

    // Cleanup all guest-local artifacts.
    if (g_active_hook != NULL) {
        CHECK(pUnhookWindowsHookEx(g_active_hook));
        g_active_hook = NULL;
    }
    DeleteFileW(inf_path);
    cleanup_ie_settings();
    CHECK(pDestroyWindow(owner));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(shd));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_reset450");
    return 0;
}
