// Dynamic Win64 guest test for setupapi.dll!SetupDiAskForOEMDisk (oemdisk269).
//
// Exercises:
//   - Named-only resolution from built-in setupapi.dll (no host mutations/network)
//   - Verified Win64 ABI (HDEVINFO, PSP_DEVINFO_DATA) + unaligned (+1) SP_DEVINFO_DATA
//   - Negative & guard cases:
//       * NULL / INVALID_HANDLE_VALUE / destroyed HDEVINFO -> ERROR_INVALID_HANDLE (6)
//       * Bad cbSize, foreign cookie, 0x4000 PAGE_NOACCESS guard -> ERROR_INVALID_PARAMETER (87)
//       * Invalid hwndParent in SP_DEVINSTALL_PARAMS -> ERROR_INVALID_WINDOW_HANDLE (1400)
//       * Headless without guest hook -> ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION (1459)
//       * SetupSetNonInteractiveMode(TRUE) even with active hook -> 1459 (hook not called)
//       * DI_QUIETINSTALL even with active hook -> 1459 (hook not called)
//   - Positive interactive modal dialog flows via real guest WH_CALLWNDPROC hook
//     and programmatic Win32 messages (zero host UI input):
//       * Cancel button & WM_CLOSE -> FALSE + ERROR_CANCELLED (1223), owner disabled/re-enabled,
//         initial DriverPath pre-populated, focus on IDC_PATH_EDIT, params unchanged
//       * DI_NOBROWSE disables IDC_BROWSE and suppresses Browse dialog
//       * In-dialog rejection of empty, missing, no-INF dir, non-INF file, UNC, and overlong paths
//         with IDC_STATUS feedback while keeping the dialog open until valid path accepted
//       * Set-global OEM directory selection (trailing slash normalized, DI_ENUMSINGLEINF cleared)
//         verified via SetupDiGetDeviceInstallParamsW/A + SetupDiBuildDriverInfoList
//       * Device-element single .inf selection on odd (+1) SP_DEVINFO_DATA (DI_ENUMSINGLEINF set,
//         set-global DriverPath untouched) + SetupDiBuildDriverInfoList
//       * Nested "Browse..." -> "Locate File" modal dialog: cancel leaves edit unchanged;
//         folder double-click into Sub + .inf double-click populates Oem\Sub and commits
//       * Re-entrant SetupDiDeleteDeviceInfo / SetupDiDestroyDeviceInfoList during modal UI
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define G_ERROR_INVALID_HANDLE                   6u
#define G_ERROR_INVALID_PARAMETER                87u
#define G_ERROR_CANCELLED                        1223u
#define G_ERROR_INVALID_WINDOW_HANDLE            1400u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_DI_NOBROWSE                            0x00000200u
#define G_DI_ENUMSINGLEINF                       0x00010000u
#define G_DI_QUIETINSTALL                        0x00800000u
#define G_DICD_GENERATE_ID                       0x00000001u
#define G_SPDIT_CLASSDRIVER                      0x00000001u

#define G_WH_CALLWNDPROC                         4
#define G_WM_ENABLE                              0x000Au
#define G_WM_SETTEXT                             0x000Cu
#define G_WM_CLOSE                               0x0010u
#define G_WM_SHOWWINDOW                          0x0018u
#define G_WM_COMMAND                             0x0111u
#define G_BM_CLICK                               0x00F5u
#define G_LB_SETCURSEL                           0x0186u
#define G_LB_GETTEXT                             0x0189u
#define G_LB_GETCOUNT                            0x018Bu
#define G_LBN_DBLCLK                             2u

#define G_IDC_PATH_EDIT                          102
#define G_IDC_BROWSE                             103
#define G_IDC_STATUS                             104
#define G_IDC_BROWSE_FOLDERS                     202
#define G_IDC_BROWSE_FILES                       203

typedef struct {
    DWORD     cbSize;
    GUID      ClassGuid;
    DWORD     DevInst;
    uintptr_t Reserved;
} G_SP_DEVINFO_DATA;

typedef struct {
    DWORD     cbSize;
    DWORD     Flags;
    DWORD     FlagsEx;
    DWORD     _pad0;
    HWND      hwndParent;
    uintptr_t InstallMsgHandler;
    uintptr_t InstallMsgHandlerContext;
    HANDLE    FileQueue;
    uintptr_t ClassInstallReserved;
    DWORD     Reserved;
    WCHAR     DriverPath[260];
} G_SP_DEVINSTALL_PARAMS_W;

typedef struct {
    DWORD     cbSize;
    DWORD     Flags;
    DWORD     FlagsEx;
    DWORD     _pad0;
    HWND      hwndParent;
    uintptr_t InstallMsgHandler;
    uintptr_t InstallMsgHandlerContext;
    HANDLE    FileQueue;
    uintptr_t ClassInstallReserved;
    DWORD     Reserved;
    CHAR      DriverPath[260];
} G_SP_DEVINSTALL_PARAMS_A;

typedef struct {
    DWORD     cbSize;
    DWORD     DriverType;
    uintptr_t Reserved;
    WCHAR     Description[256];
    WCHAR     MfgName[256];
    WCHAR     ProviderName[256];
    FILETIME  DriverDate;
    uint64_t  DriverVersion;
} G_SP_DRVINFO_DATA_W;

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_SP_DEVINFO_DATA) == 32, "SP_DEVINFO_DATA size");
_Static_assert(sizeof(G_SP_DEVINSTALL_PARAMS_W) == 584, "SP_DEVINSTALL_PARAMS_W size");
_Static_assert(offsetof(G_SP_DEVINSTALL_PARAMS_W, hwndParent) == 16, "hwndParent offset");
_Static_assert(offsetof(G_SP_DEVINSTALL_PARAMS_W, DriverPath) == 60, "DriverPathW offset");
_Static_assert(sizeof(G_SP_DEVINSTALL_PARAMS_A) == 320, "SP_DEVINSTALL_PARAMS_A size");
_Static_assert(offsetof(G_SP_DEVINSTALL_PARAMS_A, DriverPath) == 60, "DriverPathA offset");
_Static_assert(sizeof(G_SP_DRVINFO_DATA_W) == 1568, "SP_DRVINFO_DATA_W size");
_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT size");

/* GUID_DEVCLASS_DISPLAY {4D36E968-E325-11CE-BFC1-08002BE10318} */
static const GUID G_GUID_DEVCLASS_DISPLAY = {
    0x4D36E968u, 0xE325u, 0x11CEu,
    { 0xBFu, 0xC1u, 0x08u, 0x00u, 0x2Bu, 0xE1u, 0x03u, 0x18u }
};

/* Target & companion setupapi.dll signatures */
typedef BOOL   (WINAPI *fn_SetupDiAskForOEMDisk)(HANDLE, void *);
typedef HANDLE (WINAPI *fn_SetupDiCreateDeviceInfoList)(const GUID *, HWND);
typedef BOOL   (WINAPI *fn_SetupDiDestroyDeviceInfoList)(HANDLE);
typedef BOOL   (WINAPI *fn_SetupDiCreateDeviceInfoW)(HANDLE, LPCWSTR, const GUID *, LPCWSTR, HWND, DWORD, void *);
typedef BOOL   (WINAPI *fn_SetupDiDeleteDeviceInfo)(HANDLE, void *);
typedef BOOL   (WINAPI *fn_SetupDiGetDeviceInstallParamsW)(HANDLE, const void *, void *);
typedef BOOL   (WINAPI *fn_SetupDiGetDeviceInstallParamsA)(HANDLE, const void *, void *);
typedef BOOL   (WINAPI *fn_SetupDiSetDeviceInstallParamsW)(HANDLE, const void *, const void *);
typedef BOOL   (WINAPI *fn_SetupDiBuildDriverInfoList)(HANDLE, void *, DWORD);
typedef BOOL   (WINAPI *fn_SetupDiEnumDriverInfoW)(HANDLE, void *, DWORD, DWORD, void *);
typedef BOOL   (WINAPI *fn_SetupSetNonInteractiveMode)(BOOL);

/* user32.dll signatures */
typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetDlgCtrlID)(HWND);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef BOOL    (WINAPI *fn_SetDlgItemTextW)(HWND, int, LPCWSTR);
typedef HWND    (WINAPI *fn_GetFocus)(void);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *fn_SendDlgItemMessageW)(HWND, int, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);

static fn_CallNextHookEx               g_CallNextHookEx               = NULL;
static fn_GetDlgItem                   g_GetDlgItem                   = NULL;
static fn_GetDlgCtrlID                 g_GetDlgCtrlID                 = NULL;
static fn_GetWindowTextW               g_GetWindowTextW               = NULL;
static fn_SetDlgItemTextW              g_SetDlgItemTextW              = NULL;
static fn_GetFocus                     g_GetFocus                     = NULL;
static fn_PostMessageW                 g_PostMessageW                 = NULL;
static fn_SendMessageW                 g_SendMessageW                 = NULL;
static fn_SendDlgItemMessageW          g_SendDlgItemMessageW          = NULL;
static fn_IsWindowEnabled              g_IsWindowEnabled              = NULL;
static fn_SetupDiDeleteDeviceInfo      g_SetupDiDeleteDeviceInfo      = NULL;
static fn_SetupDiDestroyDeviceInfoList g_SetupDiDestroyDeviceInfoList = NULL;

enum {
    MODE_NONE = 0,
    MODE_CANCEL_CLICK,
    MODE_CLOSE_MSG,
    MODE_ENTER_AND_OK,
    MODE_REJECT_THEN_ACCEPT,
    MODE_VERIFY_NOBROWSE,
    MODE_BROWSE_CANCEL,
    MODE_BROWSE_PICK_SUB,
    MODE_DELETE_DEV_THEN_OK,
    MODE_DESTROY_SET_THEN_OK
};

static volatile BOOL g_armed                       = FALSE;
static volatile BOOL g_fired                       = FALSE;
static int           g_mode                        = MODE_NONE;
static HWND          g_owner_check                 = NULL;
static HWND          g_main_hwnd                   = NULL;
static HWND          g_browse_hwnd                 = NULL;
static BOOL          g_cap_owner_disabled          = FALSE;
static BOOL          g_cap_browse_enabled          = FALSE;
static BOOL          g_cap_browse_opened           = FALSE;
static BOOL          g_cap_main_disabled_in_browse = FALSE;
static BOOL          g_cap_browse_done             = FALSE;
static BOOL          g_cap_browse_texts_ok         = FALSE;
static int           g_cap_focus_id                = 0;
static int           g_cap_status_errors           = 0;
static int           g_reject_step                 = 0;
static int           g_reject_count                = 0;
static const WCHAR  *g_reject_paths[8];
static const WCHAR  *g_good_path                   = NULL;
static HANDLE        g_reenter_set                 = NULL;
static void         *g_reenter_dev                 = NULL;
static WCHAR         g_cap_title[128];
static WCHAR         g_cap_initial_edit[300];
static WCHAR         g_cap_post_browse_edit[300];

static void arm_hook(int mode, HWND owner, const WCHAR *good_path) {
    g_fired                       = FALSE;
    g_mode                        = mode;
    g_owner_check                 = owner;
    g_main_hwnd                   = NULL;
    g_browse_hwnd                 = NULL;
    g_cap_owner_disabled          = FALSE;
    g_cap_browse_enabled          = FALSE;
    g_cap_browse_opened           = FALSE;
    g_cap_main_disabled_in_browse = FALSE;
    g_cap_browse_done             = FALSE;
    g_cap_browse_texts_ok         = FALSE;
    g_cap_focus_id                = 0;
    g_cap_status_errors           = 0;
    g_reject_step                 = 0;
    g_good_path                   = good_path;
    g_cap_title[0]                = 0;
    g_cap_initial_edit[0]         = 0;
    g_cap_post_browse_edit[0]     = 0;
    g_armed                       = TRUE;
}

static LRESULT CALLBACK guest_cwp_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_armed) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;
        HWND hdlg = cwp->hwnd;

        if (cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            if (!g_fired
                && g_GetDlgItem(hdlg, G_IDC_PATH_EDIT) != NULL
                && g_GetDlgItem(hdlg, G_IDC_BROWSE) != NULL)
            {
                g_fired = TRUE;
                g_main_hwnd = hdlg;
                g_GetWindowTextW(hdlg, g_cap_title, 127);
                HWND hedit = g_GetDlgItem(hdlg, G_IDC_PATH_EDIT);
                g_GetWindowTextW(hedit, g_cap_initial_edit, 299);
                HWND hfocus = g_GetFocus();
                g_cap_focus_id = hfocus ? g_GetDlgCtrlID(hfocus) : 0;
                if (g_owner_check != NULL) {
                    g_cap_owner_disabled = !g_IsWindowEnabled(g_owner_check);
                }
                HWND hbrowse = g_GetDlgItem(hdlg, G_IDC_BROWSE);
                g_cap_browse_enabled = (hbrowse != NULL && g_IsWindowEnabled(hbrowse));

                if (g_mode == MODE_CANCEL_CLICK) {
                    g_PostMessageW(g_GetDlgItem(hdlg, IDCANCEL), G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_CLOSE_MSG) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else if (g_mode == MODE_ENTER_AND_OK) {
                    g_SetDlgItemTextW(hdlg, G_IDC_PATH_EDIT, g_good_path);
                    g_PostMessageW(g_GetDlgItem(hdlg, IDOK), G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_REJECT_THEN_ACCEPT) {
                    const WCHAR *first = (g_reject_count > 0) ? g_reject_paths[0] : g_good_path;
                    g_SetDlgItemTextW(hdlg, G_IDC_PATH_EDIT, first);
                    g_PostMessageW(g_GetDlgItem(hdlg, IDOK), G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_VERIFY_NOBROWSE) {
                    /* Attempt direct WM_COMMAND(IDC_BROWSE); DI_NOBROWSE must block it. */
                    g_SendMessageW(hdlg, G_WM_COMMAND, (WPARAM)G_IDC_BROWSE, 0);
                    g_PostMessageW(g_GetDlgItem(hdlg, IDCANCEL), G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_BROWSE_CANCEL || g_mode == MODE_BROWSE_PICK_SUB) {
                    g_PostMessageW(hbrowse, G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_DELETE_DEV_THEN_OK) {
                    g_SetupDiDeleteDeviceInfo(g_reenter_set, g_reenter_dev);
                    g_SetDlgItemTextW(hdlg, G_IDC_PATH_EDIT, g_good_path);
                    g_PostMessageW(g_GetDlgItem(hdlg, IDOK), G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_DESTROY_SET_THEN_OK) {
                    g_SetupDiDestroyDeviceInfoList(g_reenter_set);
                    g_SetDlgItemTextW(hdlg, G_IDC_PATH_EDIT, g_good_path);
                    g_PostMessageW(g_GetDlgItem(hdlg, IDOK), G_BM_CLICK, 0, 0);
                }
            } else if (g_browse_hwnd == NULL
                && g_GetDlgItem(hdlg, G_IDC_BROWSE_FILES) != NULL
                && g_GetDlgItem(hdlg, G_IDC_BROWSE_FOLDERS) != NULL)
            {
                g_browse_hwnd = hdlg;
                g_cap_browse_opened = TRUE;
                if (g_main_hwnd != NULL) {
                    g_cap_main_disabled_in_browse = !g_IsWindowEnabled(g_main_hwnd);
                }
                if (g_mode == MODE_BROWSE_CANCEL) {
                    g_PostMessageW(g_GetDlgItem(hdlg, IDCANCEL), G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_BROWSE_PICK_SUB) {
                    /* Start in Oem: folders = ["..", "Sub"]. Double-click "Sub", then "beta.inf". */
                    WCHAR item_buf[64] = {0};
                    LRESULT fcnt = g_SendDlgItemMessageW(hdlg, G_IDC_BROWSE_FOLDERS, G_LB_GETCOUNT, 0, 0);
                    if (fcnt >= 2) {
                        g_SendDlgItemMessageW(hdlg, G_IDC_BROWSE_FOLDERS, G_LB_GETTEXT, 1, (LPARAM)item_buf);
                        BOOL folder_ok = (wcscmp(item_buf, L"Sub") == 0);
                        g_SendDlgItemMessageW(hdlg, G_IDC_BROWSE_FOLDERS, G_LB_SETCURSEL, 1, 0);
                        g_SendMessageW(
                            hdlg,
                            G_WM_COMMAND,
                            (WPARAM)((DWORD)G_IDC_BROWSE_FOLDERS | ((DWORD)G_LBN_DBLCLK << 16)),
                            0
                        );
                        LRESULT inf_cnt = g_SendDlgItemMessageW(hdlg, G_IDC_BROWSE_FILES, G_LB_GETCOUNT, 0, 0);
                        item_buf[0] = 0;
                        if (inf_cnt == 1) {
                            g_SendDlgItemMessageW(hdlg, G_IDC_BROWSE_FILES, G_LB_GETTEXT, 0, (LPARAM)item_buf);
                        }
                        g_cap_browse_texts_ok = (folder_ok && inf_cnt == 1 && wcscmp(item_buf, L"beta.inf") == 0);
                        g_SendDlgItemMessageW(hdlg, G_IDC_BROWSE_FILES, G_LB_SETCURSEL, 0, 0);
                        g_PostMessageW(
                            hdlg,
                            G_WM_COMMAND,
                            (WPARAM)((DWORD)G_IDC_BROWSE_FILES | ((DWORD)G_LBN_DBLCLK << 16)),
                            0
                        );
                    } else {
                        g_PostMessageW(g_GetDlgItem(hdlg, IDCANCEL), G_BM_CLICK, 0, 0);
                    }
                }
            }
        } else if (cwp->message == G_WM_ENABLE
            && cwp->wParam != 0u
            && g_main_hwnd != NULL
            && hdlg == g_main_hwnd
            && g_cap_browse_opened
            && !g_cap_browse_done)
        {
            g_cap_browse_done = TRUE;
            g_PostMessageW(g_GetDlgItem(g_main_hwnd, IDOK), G_BM_CLICK, 0, 0);
        } else if (cwp->message == G_WM_SETTEXT && g_main_hwnd != NULL && cwp->lParam != 0) {
            HWND hstatus = g_GetDlgItem(g_main_hwnd, G_IDC_STATUS);
            HWND hedit   = g_GetDlgItem(g_main_hwnd, G_IDC_PATH_EDIT);
            const WCHAR *txt = (const WCHAR *)(uintptr_t)cwp->lParam;
            if (hdlg == hstatus && txt[0] != 0) {
                g_cap_status_errors++;
                if (g_mode == MODE_REJECT_THEN_ACCEPT) {
                    g_reject_step++;
                    const WCHAR *next = (g_reject_step < g_reject_count)
                        ? g_reject_paths[g_reject_step]
                        : g_good_path;
                    g_SetDlgItemTextW(g_main_hwnd, G_IDC_PATH_EDIT, next);
                    g_PostMessageW(g_GetDlgItem(g_main_hwnd, IDOK), G_BM_CLICK, 0, 0);
                }
            } else if (hdlg == hedit && g_cap_browse_done) {
                wcsncpy(g_cap_post_browse_edit, txt, 299);
                g_cap_post_browse_edit[299] = 0;
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

static BOOL write_ascii_file(const WCHAR *path, const char *text) {
    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD len = (DWORD)strlen(text);
    DWORD written = 0;
    BOOL ok = WriteFile(h, text, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

static void init_install_params_w(
    G_SP_DEVINSTALL_PARAMS_W *p,
    DWORD flags,
    HWND parent,
    const WCHAR *driver_path
) {
    memset(p, 0, sizeof(*p));
    p->cbSize = (DWORD)sizeof(*p);
    p->Flags = flags;
    p->hwndParent = parent;
    if (driver_path != NULL) {
        wcsncpy(p->DriverPath, driver_path, 259);
        p->DriverPath[259] = 0;
    }
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE sa  = LoadLibraryW(L"setupapi.dll");
    CHECK(k32 != NULL && u32 != NULL && sa != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(sa));

    GET(sa, fn_SetupDiAskForOEMDisk, SetupDiAskForOEMDisk);
    GET(sa, fn_SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoList);
    GET(sa, fn_SetupDiDestroyDeviceInfoList, SetupDiDestroyDeviceInfoList);
    GET(sa, fn_SetupDiCreateDeviceInfoW, SetupDiCreateDeviceInfoW);
    GET(sa, fn_SetupDiDeleteDeviceInfo, SetupDiDeleteDeviceInfo);
    GET(sa, fn_SetupDiGetDeviceInstallParamsW, SetupDiGetDeviceInstallParamsW);
    GET(sa, fn_SetupDiGetDeviceInstallParamsA, SetupDiGetDeviceInstallParamsA);
    GET(sa, fn_SetupDiSetDeviceInstallParamsW, SetupDiSetDeviceInstallParamsW);
    GET(sa, fn_SetupDiBuildDriverInfoList, SetupDiBuildDriverInfoList);
    GET(sa, fn_SetupDiEnumDriverInfoW, SetupDiEnumDriverInfoW);
    GET(sa, fn_SetupSetNonInteractiveMode, SetupSetNonInteractiveMode);

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetDlgCtrlID, GetDlgCtrlID);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_SetDlgItemTextW, SetDlgItemTextW);
    GET(u32, fn_GetFocus, GetFocus);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_SendMessageW, SendMessageW);
    GET(u32, fn_SendDlgItemMessageW, SendDlgItemMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);

    g_CallNextHookEx               = pCallNextHookEx;
    g_GetDlgItem                   = pGetDlgItem;
    g_GetDlgCtrlID                 = pGetDlgCtrlID;
    g_GetWindowTextW               = pGetWindowTextW;
    g_SetDlgItemTextW              = pSetDlgItemTextW;
    g_GetFocus                     = pGetFocus;
    g_PostMessageW                 = pPostMessageW;
    g_SendMessageW                 = pSendMessageW;
    g_SendDlgItemMessageW          = pSendDlgItemMessageW;
    g_IsWindowEnabled              = pIsWindowEnabled;
    g_SetupDiDeleteDeviceInfo      = pSetupDiDeleteDeviceInfo;
    g_SetupDiDestroyDeviceInfoList = pSetupDiDestroyDeviceInfoList;

    BOOL prev_non_interactive = pSetupSetNonInteractiveMode(FALSE);

    /* Stage guest-local OEM INF fixture under %TEMP%\pf_oemdisk269_<pid>. */
    WCHAR tmp_dir[MAX_PATH] = {0};
    DWORD tmp_len = GetTempPathW(MAX_PATH, tmp_dir);
    CHECK(tmp_len > 0 && tmp_len < MAX_PATH - 80);
    while (tmp_len > 3 && tmp_dir[tmp_len - 1] == L'\\') {
        tmp_dir[--tmp_len] = 0;
    }

    WCHAR base_dir[MAX_PATH]  = {0};
    WCHAR empty_dir[MAX_PATH] = {0};
    WCHAR oem_dir[MAX_PATH]   = {0};
    WCHAR oem_slash[MAX_PATH] = {0};
    WCHAR sub_dir[MAX_PATH]   = {0};
    WCHAR alpha_inf[MAX_PATH] = {0};
    WCHAR notes_txt[MAX_PATH] = {0};
    WCHAR beta_inf[MAX_PATH]  = {0};
    WCHAR miss_dir[MAX_PATH]  = {0};
    WCHAR long_path[300];

    swprintf(base_dir,  MAX_PATH, L"%ls\\pf_oemdisk269_%lu", tmp_dir, (unsigned long)GetCurrentProcessId());
    swprintf(empty_dir, MAX_PATH, L"%ls\\Empty", base_dir);
    swprintf(oem_dir,   MAX_PATH, L"%ls\\Oem", base_dir);
    swprintf(oem_slash, MAX_PATH, L"%ls\\Oem\\", base_dir);
    swprintf(sub_dir,   MAX_PATH, L"%ls\\Oem\\Sub", base_dir);
    swprintf(alpha_inf, MAX_PATH, L"%ls\\Oem\\alpha.inf", base_dir);
    swprintf(notes_txt, MAX_PATH, L"%ls\\Oem\\notes.txt", base_dir);
    swprintf(beta_inf,  MAX_PATH, L"%ls\\Oem\\Sub\\beta.inf", base_dir);
    swprintf(miss_dir,  MAX_PATH, L"%ls\\Missing", base_dir);

    long_path[0] = L'C';
    long_path[1] = L':';
    long_path[2] = L'\\';
    for (int i = 3; i < 270; i++) long_path[i] = L'a';
    long_path[270] = 0;

    CreateDirectoryW(base_dir, NULL);
    CHECK(CreateDirectoryW(empty_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(oem_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(sub_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    const char *alpha_text =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Display\r\n"
        "ClassGuid={4d36e968-e325-11ce-bfc1-08002be10318}\r\n"
        "Provider=%Prov%\r\n"
        "DriverVer=01/15/2025,2.3.4.5\r\n"
        "[Manufacturer]\r\n"
        "%Mfg%=Models,NTamd64\r\n"
        "[Models.NTamd64]\r\n"
        "%Desc%=InstallSec,PCI\\VEN_106B&DEV_OEM1\r\n"
        "[Strings]\r\n"
        "Prov=\"Alpha Corp\"\r\n"
        "Mfg=\"Alpha Corp\"\r\n"
        "Desc=\"Alpha Guest Display\"\r\n";

    const char *beta_text =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Display\r\n"
        "ClassGuid={4d36e968-e325-11ce-bfc1-08002be10318}\r\n"
        "Provider=%Prov%\r\n"
        "DriverVer=02/20/2025,3.4.5.6\r\n"
        "[Manufacturer]\r\n"
        "%Mfg%=Models,NTamd64\r\n"
        "[Models.NTamd64]\r\n"
        "%Desc%=InstallSec,PCI\\VEN_106B&DEV_OEM2\r\n"
        "[Strings]\r\n"
        "Prov=\"Beta Corp\"\r\n"
        "Mfg=\"Beta Corp\"\r\n"
        "Desc=\"Beta Guest Display\"\r\n";

    CHECK(write_ascii_file(alpha_inf, alpha_text));
    CHECK(write_ascii_file(notes_txt, "not an inf file"));
    CHECK(write_ascii_file(beta_inf, beta_text));

    /* --------------------------------------------------------------------- */
    /* 1. Negative, guard-page, headless-refusal & non-interactive checks    */
    /* --------------------------------------------------------------------- */
    CHECK(pSetupDiAskForOEMDisk(NULL, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);
    CHECK(pSetupDiAskForOEMDisk(INVALID_HANDLE_VALUE, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);

    HANDLE set = pSetupDiCreateDeviceInfoList(&G_GUID_DEVCLASS_DISPLAY, NULL);
    CHECK(set != INVALID_HANDLE_VALUE);

    /* Wrong cbSize and foreign/zero SP_DEVINFO_DATA cookie. */
    G_SP_DEVINFO_DATA bad_dev;
    memset(&bad_dev, 0, sizeof(bad_dev));
    bad_dev.cbSize = 28u;
    CHECK(pSetupDiAskForOEMDisk(set, &bad_dev) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    bad_dev.cbSize = (DWORD)sizeof(bad_dev);
    CHECK(pSetupDiAskForOEMDisk(set, &bad_dev) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* 0x4000-stride PAGE_NOACCESS guard page checks. */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(pSetupDiAskForOEMDisk(set, guard) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(pSetupDiAskForOEMDisk(set, guard - 16) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));

    /* Invalid hwndParent in SP_DEVINSTALL_PARAMS -> ERROR_INVALID_WINDOW_HANDLE. */
    G_SP_DEVINSTALL_PARAMS_W params_w;
    init_install_params_w(&params_w, 0u, (HWND)(uintptr_t)0xDEADBEEFu, oem_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK(pSetupDiAskForOEMDisk(set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    /* Headless without any guest hook MUST fail honestly without mutating DriverPath. */
    init_install_params_w(&params_w, 0u, NULL, oem_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK(pSetupDiAskForOEMDisk(set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    /* --------------------------------------------------------------------- */
    /* 2. Positive interactive modal dialog tests via guest WH_CALLWNDPROC   */
    /* --------------------------------------------------------------------- */
    HWND owner = pCreateWindowExW(
        0, L"Static", L"OEM Owner Window", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(owner != NULL);

    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)guest_cwp_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    /* 2a. SetupSetNonInteractiveMode(TRUE) refuses UI even when a guest hook is installed. */
    pSetupSetNonInteractiveMode(TRUE);
    arm_hook(MODE_ENTER_AND_OK, NULL, oem_dir);
    CHECK(pSetupDiAskForOEMDisk(set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    g_armed = FALSE;
    CHECK(!g_fired);
    pSetupSetNonInteractiveMode(FALSE);

    /* 2b. DI_QUIETINSTALL refuses UI even when a guest hook is installed. */
    init_install_params_w(&params_w, G_DI_QUIETINSTALL, owner, oem_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    arm_hook(MODE_ENTER_AND_OK, owner, oem_dir);
    CHECK(pSetupDiAskForOEMDisk(set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    g_armed = FALSE;
    CHECK(!g_fired);

    /* 2c. Cancel button & WM_CLOSE preserve existing DriverPath & Flags, disable/re-enable owner. */
    init_install_params_w(&params_w, G_DI_ENUMSINGLEINF, owner, L"C:\\KeepMe");
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    arm_hook(MODE_CANCEL_CLICK, owner, NULL);
    CHECK(pSetupDiAskForOEMDisk(set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_CANCELLED);
    g_armed = FALSE;
    CHECK(g_fired && g_cap_owner_disabled && g_cap_browse_enabled);
    CHECK(pIsWindowEnabled(owner));
    CHECK(wcscmp(g_cap_title, L"Install From Disk") == 0);
    CHECK(wcscmp(g_cap_initial_edit, L"C:\\KeepMe") == 0);
    CHECK(g_cap_focus_id == G_IDC_PATH_EDIT);

    memset(&params_w, 0, sizeof(params_w));
    params_w.cbSize = (DWORD)sizeof(params_w);
    CHECK(pSetupDiGetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK((params_w.Flags & G_DI_ENUMSINGLEINF) != 0u);
    CHECK(wcscmp(params_w.DriverPath, L"C:\\KeepMe") == 0);

    arm_hook(MODE_CLOSE_MSG, owner, NULL);
    CHECK(pSetupDiAskForOEMDisk(set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_CANCELLED);
    g_armed = FALSE;
    CHECK(g_fired && pIsWindowEnabled(owner));

    /* 2d. DI_NOBROWSE disables Browse button and ignores direct IDC_BROWSE command. */
    init_install_params_w(&params_w, G_DI_NOBROWSE, owner, oem_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    arm_hook(MODE_VERIFY_NOBROWSE, owner, NULL);
    CHECK(pSetupDiAskForOEMDisk(set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_CANCELLED);
    g_armed = FALSE;
    CHECK(g_fired && !g_cap_browse_enabled && !g_cap_browse_opened);

    /* 2e. In-dialog validation rejects invalid paths while staying open, then accepts Oem\. */
    init_install_params_w(&params_w, G_DI_ENUMSINGLEINF, owner, L"");
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    g_reject_paths[0] = L"";
    g_reject_paths[1] = miss_dir;
    g_reject_paths[2] = empty_dir;
    g_reject_paths[3] = notes_txt;
    g_reject_paths[4] = L"\\\\server\\share\\drv";
    g_reject_paths[5] = long_path;
    g_reject_count = 6;
    arm_hook(MODE_REJECT_THEN_ACCEPT, owner, oem_slash);
    CHECK(pSetupDiAskForOEMDisk(set, NULL) == TRUE);
    CHECK(GetLastError() == 0u);
    g_armed = FALSE;
    CHECK(g_fired && g_cap_status_errors == 6);

    memset(&params_w, 0, sizeof(params_w));
    params_w.cbSize = (DWORD)sizeof(params_w);
    CHECK(pSetupDiGetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK((params_w.Flags & G_DI_ENUMSINGLEINF) == 0u);
    CHECK(wcscmp(params_w.DriverPath, oem_dir) == 0);

    G_SP_DEVINSTALL_PARAMS_A params_a;
    memset(&params_a, 0, sizeof(params_a));
    params_a.cbSize = (DWORD)sizeof(params_a);
    CHECK(pSetupDiGetDeviceInstallParamsA(set, NULL, &params_a));
    CHECK((params_a.Flags & G_DI_ENUMSINGLEINF) == 0u);
    CHECK(params_a.DriverPath[0] != 0);

    /* End-to-end: SetupDiBuildDriverInfoList builds class driver list from chosen OEM directory. */
    CHECK(pSetupDiBuildDriverInfoList(set, NULL, G_SPDIT_CLASSDRIVER) == TRUE);
    G_SP_DRVINFO_DATA_W drv;
    memset(&drv, 0, sizeof(drv));
    drv.cbSize = (DWORD)sizeof(drv);
    CHECK(pSetupDiEnumDriverInfoW(set, NULL, G_SPDIT_CLASSDRIVER, 0u, &drv) == TRUE);
    CHECK(wcscmp(drv.Description, L"Alpha Guest Display") == 0);

    /* 2f. Device-element scope with odd (+1) unaligned SP_DEVINFO_DATA picking a single .inf. */
    BYTE dev_raw[34];
    memset(dev_raw, 0xAA, sizeof(dev_raw));
    BYTE *dev_ptr = dev_raw + 1;
    DWORD cb32 = 32u;
    memcpy(dev_ptr, &cb32, sizeof(cb32));
    CHECK(pSetupDiCreateDeviceInfoW(
        set, L"Display", &G_GUID_DEVCLASS_DISPLAY, L"Guest OEM Display",
        owner, G_DICD_GENERATE_ID, dev_ptr
    ) == TRUE);
    CHECK(dev_raw[0] == 0xAAu && dev_raw[33] == 0xAAu);

    arm_hook(MODE_ENTER_AND_OK, owner, beta_inf);
    CHECK(pSetupDiAskForOEMDisk(set, dev_ptr) == TRUE);
    CHECK(GetLastError() == 0u);
    g_armed = FALSE;
    CHECK(g_fired && dev_raw[0] == 0xAAu && dev_raw[33] == 0xAAu);

    memset(&params_w, 0, sizeof(params_w));
    params_w.cbSize = (DWORD)sizeof(params_w);
    CHECK(pSetupDiGetDeviceInstallParamsW(set, dev_ptr, &params_w));
    CHECK((params_w.Flags & G_DI_ENUMSINGLEINF) != 0u);
    CHECK(wcscmp(params_w.DriverPath, beta_inf) == 0);

    /* Set-global DriverPath remains separate (still oem_dir). */
    memset(&params_w, 0, sizeof(params_w));
    params_w.cbSize = (DWORD)sizeof(params_w);
    CHECK(pSetupDiGetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK(wcscmp(params_w.DriverPath, oem_dir) == 0);

    CHECK(pSetupDiBuildDriverInfoList(set, dev_ptr, G_SPDIT_CLASSDRIVER) == TRUE);
    memset(&drv, 0, sizeof(drv));
    drv.cbSize = (DWORD)sizeof(drv);
    CHECK(pSetupDiEnumDriverInfoW(set, dev_ptr, G_SPDIT_CLASSDRIVER, 0u, &drv) == TRUE);
    CHECK(wcscmp(drv.Description, L"Beta Guest Display") == 0);

    /* 2g. Nested "Browse..." -> "Locate File": cancel leaves edit unchanged; accept picks Sub. */
    init_install_params_w(&params_w, 0u, owner, oem_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));

    arm_hook(MODE_BROWSE_CANCEL, owner, NULL);
    CHECK(pSetupDiAskForOEMDisk(set, NULL) == TRUE);
    g_armed = FALSE;
    CHECK(g_cap_browse_opened && g_cap_main_disabled_in_browse && g_cap_browse_done);
    memset(&params_w, 0, sizeof(params_w));
    params_w.cbSize = (DWORD)sizeof(params_w);
    CHECK(pSetupDiGetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK(wcscmp(params_w.DriverPath, oem_dir) == 0);

    arm_hook(MODE_BROWSE_PICK_SUB, owner, NULL);
    CHECK(pSetupDiAskForOEMDisk(set, NULL) == TRUE);
    g_armed = FALSE;
    CHECK(g_cap_browse_opened && g_cap_main_disabled_in_browse && g_cap_browse_done && g_cap_browse_texts_ok);
    CHECK(wcscmp(g_cap_post_browse_edit, sub_dir) == 0);
    memset(&params_w, 0, sizeof(params_w));
    params_w.cbSize = (DWORD)sizeof(params_w);
    CHECK(pSetupDiGetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK((params_w.Flags & G_DI_ENUMSINGLEINF) == 0u);
    CHECK(wcscmp(params_w.DriverPath, sub_dir) == 0);

    /* 2h. Re-entrant deletion of device element & destruction of set during modal dialog. */
    g_reenter_set = set;
    g_reenter_dev = dev_ptr;
    arm_hook(MODE_DELETE_DEV_THEN_OK, owner, oem_dir);
    CHECK(pSetupDiAskForOEMDisk(set, dev_ptr) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    g_armed = FALSE;
    CHECK(g_fired);

    arm_hook(MODE_DESTROY_SET_THEN_OK, owner, oem_dir);
    CHECK(pSetupDiAskForOEMDisk(set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);
    g_armed = FALSE;
    CHECK(g_fired);

    /* Already-destroyed HDEVINFO fails with ERROR_INVALID_HANDLE. */
    CHECK(pSetupDiAskForOEMDisk(set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);

    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    pSetupSetNonInteractiveMode(prev_non_interactive);

    /* Clean up guest temp fixture. */
    DeleteFileW(beta_inf);
    DeleteFileW(notes_txt);
    DeleteFileW(alpha_inf);
    RemoveDirectoryW(sub_dir);
    RemoveDirectoryW(oem_dir);
    RemoveDirectoryW(empty_dir);
    RemoveDirectoryW(base_dir);

    CHECK(FreeLibrary(sa));
    CHECK(FreeLibrary(u32));
    puts("PASS zero_oemdisk269");
    return 0;
}
