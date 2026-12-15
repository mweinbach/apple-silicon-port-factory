// Dynamic Win64 guest test for setupapi.dll!SetupDiSelectOEMDrv (oem275).
//
// Exercises:
//   - Named-only resolution from built-in setupapi.dll (no host mutations/network)
//   - Verified Win64 ABI (HWND, HDEVINFO, PSP_DEVINFO_DATA) + unaligned (+1) SP_DEVINFO_DATA
//   - Negative & guard cases:
//       * NULL / INVALID_HANDLE_VALUE / destroyed HDEVINFO -> ERROR_INVALID_HANDLE (6)
//       * Classless set with NULL DeviceInfoData -> ERROR_NO_ASSOCIATED_CLASS (0xe0000200)
//       * Bad cbSize, foreign cookie, 0x4000 PAGE_NOACCESS guard -> ERROR_INVALID_PARAMETER (87)
//       * PAGE_READONLY SP_DEVINFO_DATA -> ERROR_INVALID_USER_BUFFER (1784)
//       * Invalid hwndParent (arg1 & params) -> ERROR_INVALID_WINDOW_HANDLE (1400)
//       * Cross-thread hwndParent -> ERROR_WINDOW_OF_OTHER_THREAD (1408)
//       * Headless without guest hook -> ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION (1459)
//       * SetupSetNonInteractiveMode(TRUE) & DI_QUIETINSTALL even with hook -> 1459
//       * DI_NODI_DEFAULTACTION -> ERROR_DI_DO_DEFAULT (0xe000020e)
//       * DI_USECI_SELECTSTRINGS / URL / ALTPLATFORM -> ERROR_NOT_SUPPORTED (50)
//       * Registered class Installer32 & device CoInstallers32 -> ERROR_CALL_NOT_IMPLEMENTED (120)
//   - Positive interactive modal flows via guest WH_CALLWNDPROC hook driving both
//     "Install From Disk" and "Select a driver" dialogs:
//       * Cancel at disk prompt -> ERROR_CANCELLED, pre-existing state intact
//       * Wrong-class INF dir -> ERROR_DI_BAD_PATH, pre-existing state intact
//       * Cancel at driver prompt after IDNO -> ERROR_CANCELLED, confirms zero pre-commit mutation
//       * Global acceptance of candidate #2 with hwndParent override, DI_SHOWOEM preserved,
//         DI_NOBROWSE honored, DI_COMPAT_FROM_CLASS cleared, DI_DIDCLASS|DI_MULTMFGS set,
//         recursive SetupDiSelectOEMDrv -> ERROR_BUSY, verified via GetSelectedDriver/Enum/Detail
//       * Per-device odd (+1) unaligned SP_DEVINFO_DATA with zeroed ClassGuid + SPDRP_HARDWAREID
//         selecting matching COMPAT single-INF driver, ClassGuid written back, global untouched
//       * Re-entrant selection change, device delete, and set destroy detected after modal UI
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define G_ERROR_INVALID_HANDLE                   6u
#define G_ERROR_NOT_SUPPORTED                    50u
#define G_ERROR_INVALID_PARAMETER                87u
#define G_ERROR_CALL_NOT_IMPLEMENTED             120u
#define G_ERROR_BUSY                             170u
#define G_ERROR_CANCELLED                        1223u
#define G_ERROR_INVALID_WINDOW_HANDLE            1400u
#define G_ERROR_WINDOW_OF_OTHER_THREAD           1408u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u
#define G_ERROR_INVALID_USER_BUFFER              1784u
#define G_ERROR_NO_ASSOCIATED_CLASS              0xE0000200u
#define G_ERROR_DI_DO_DEFAULT                    0xE000020Eu
#define G_ERROR_DI_BAD_PATH                      0xE0000214u

#define G_DI_SHOWOEM                             0x00000001u
#define G_DI_DIDCOMPAT                           0x00000010u
#define G_DI_DIDCLASS                            0x00000020u
#define G_DI_NOBROWSE                            0x00000200u
#define G_DI_MULTMFGS                            0x00000400u
#define G_DI_ENUMSINGLEINF                       0x00010000u
#define G_DI_COMPAT_FROM_CLASS                   0x00080000u
#define G_DI_NODI_DEFAULTACTION                  0x00200000u
#define G_DI_QUIETINSTALL                        0x00800000u
#define G_DI_USECI_SELECTSTRINGS                 0x08000000u
#define G_DI_FLAGSEX_DRIVERLIST_FROM_URL         0x00200000u
#define G_DI_FLAGSEX_ALTPLATFORM_DRVSEARCH       0x10000000u

#define G_DICD_GENERATE_ID                       0x00000001u
#define G_SPDIT_CLASSDRIVER                      0x00000001u
#define G_SPDRP_HARDWAREID                       0x00000001u
#define G_DICS_FLAG_GLOBAL                       0x00000001u
#define G_DIREG_DRV                              0x00000002u

#define G_WH_CALLWNDPROC                         4
#define G_WM_SHOWWINDOW                          0x0018u
#define G_BM_CLICK                               0x00F5u
#define G_IDC_PATH_EDIT                          102
#define G_IDC_BROWSE                             103
#define G_IDC_BODY_STATIC                        0xFFFF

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
    DWORD     cbSize;
    FILETIME  InfDate;
    DWORD     CompatIDsOffset;
    DWORD     CompatIDsLength;
    uintptr_t Reserved;
    WCHAR     SectionName[256];
    WCHAR     InfFileName[260];
    WCHAR     DrvDescription[256];
    WCHAR     HardwareID[1];
} G_SP_DRVINFO_DETAIL_DATA_W;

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
_Static_assert(sizeof(G_SP_DRVINFO_DATA_W) == 1568, "SP_DRVINFO_DATA_W size");
_Static_assert(sizeof(G_SP_DRVINFO_DETAIL_DATA_W) == 1584, "SP_DRVINFO_DETAIL_DATA_W size");
_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT size");

/* Synthetic test class GUID {7a4c2750-19b4-4e28-8c31-90a275000002} */
static const GUID G_SYNTH_CLASS = {
    0x7A4C2750u, 0x19B4u, 0x4E28u,
    { 0x8Cu, 0x31u, 0x90u, 0xA2u, 0x75u, 0x00u, 0x00u, 0x02u }
};
static const WCHAR G_SYNTH_CLASS_SUBKEY[] =
    L"SYSTEM\\CurrentControlSet\\Control\\Class\\{7a4c2750-19b4-4e28-8c31-90a275000002}";

typedef BOOL   (WINAPI *fn_SetupDiSelectOEMDrv)(HWND, HANDLE, void *);
typedef HANDLE (WINAPI *fn_SetupDiCreateDeviceInfoList)(const GUID *, HWND);
typedef BOOL   (WINAPI *fn_SetupDiDestroyDeviceInfoList)(HANDLE);
typedef BOOL   (WINAPI *fn_SetupDiCreateDeviceInfoW)(HANDLE, LPCWSTR, const GUID *, LPCWSTR, HWND, DWORD, void *);
typedef BOOL   (WINAPI *fn_SetupDiRegisterDeviceInfo)(HANDLE, void *, DWORD, void *, void *, void *);
typedef BOOL   (WINAPI *fn_SetupDiDeleteDeviceInfo)(HANDLE, const void *);
typedef BOOL   (WINAPI *fn_SetupDiRemoveDevice)(HANDLE, const void *);
typedef BOOL   (WINAPI *fn_SetupDiGetDeviceInstallParamsW)(HANDLE, const void *, void *);
typedef BOOL   (WINAPI *fn_SetupDiGetDeviceInstallParamsA)(HANDLE, const void *, void *);
typedef BOOL   (WINAPI *fn_SetupDiSetDeviceInstallParamsW)(HANDLE, const void *, const void *);
typedef BOOL   (WINAPI *fn_SetupDiBuildDriverInfoList)(HANDLE, void *, DWORD);
typedef BOOL   (WINAPI *fn_SetupDiEnumDriverInfoW)(HANDLE, void *, DWORD, DWORD, void *);
typedef BOOL   (WINAPI *fn_SetupDiGetDriverInfoDetailW)(HANDLE, void *, void *, void *, DWORD, DWORD *);
typedef BOOL   (WINAPI *fn_SetupDiGetSelectedDriverW)(HANDLE, void *, void *);
typedef BOOL   (WINAPI *fn_SetupDiSetSelectedDriverW)(HANDLE, void *, void *);
typedef BOOL   (WINAPI *fn_SetupDiSetDeviceRegistryPropertyW)(HANDLE, const void *, DWORD, const BYTE *, DWORD);
typedef HKEY   (WINAPI *fn_SetupDiCreateDevRegKeyW)(HANDLE, const void *, DWORD, DWORD, DWORD, HANDLE, LPCWSTR);
typedef BOOL   (WINAPI *fn_SetupSetNonInteractiveMode)(BOOL);

typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef BOOL    (WINAPI *fn_SetDlgItemTextW)(HWND, int, LPCWSTR);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);

typedef LONG (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

static fn_SetupDiSelectOEMDrv            g_SetupDiSelectOEMDrv            = NULL;
static fn_SetupDiDeleteDeviceInfo        g_SetupDiDeleteDeviceInfo        = NULL;
static fn_SetupDiDestroyDeviceInfoList   g_SetupDiDestroyDeviceInfoList   = NULL;
static fn_SetupDiGetDeviceInstallParamsW g_SetupDiGetDeviceInstallParamsW = NULL;
static fn_SetupDiGetSelectedDriverW      g_SetupDiGetSelectedDriverW      = NULL;
static fn_SetupDiSetSelectedDriverW      g_SetupDiSetSelectedDriverW      = NULL;

static fn_CallNextHookEx                 g_CallNextHookEx                 = NULL;
static fn_GetDlgItem                     g_GetDlgItem                     = NULL;
static fn_GetWindowTextW                 g_GetWindowTextW                 = NULL;
static fn_SetDlgItemTextW                g_SetDlgItemTextW                = NULL;
static fn_PostMessageW                   g_PostMessageW                   = NULL;
static fn_IsWindowEnabled                g_IsWindowEnabled                = NULL;
static fn_CreateWindowExW                g_CreateWindowExW                = NULL;
static fn_DestroyWindow                  g_DestroyWindow                  = NULL;

enum {
    MODE_NONE = 0,
    MODE_CANCEL_DISK,
    MODE_PICK_AND_SELECT,
    MODE_PICK_AND_CANCEL_DRIVER,
    MODE_DELETE_DEV_IN_DISK,
    MODE_MUTATE_SEL_IN_DRIVER,
    MODE_DESTROY_SET_IN_DRIVER
};

static volatile BOOL g_armed                       = FALSE;
static int           g_mode                        = MODE_NONE;
static HWND          g_owner_check                 = NULL;
static const WCHAR  *g_disk_path                   = NULL;
static int           g_accept_index                = 0;
static BOOL          g_check_pre_commit            = FALSE;
static BOOL          g_check_recursive             = FALSE;
static HANDLE        g_hook_set                    = NULL;
static void         *g_hook_dev                    = NULL;
static const WCHAR  *g_expect_pre_path             = NULL;
static const WCHAR  *g_expect_pre_desc             = NULL;

static int           g_disk_shown                  = 0;
static int           g_driver_shown                = 0;
static BOOL          g_saw_owner_disabled_disk     = FALSE;
static BOOL          g_saw_owner_disabled_driver   = FALSE;
static BOOL          g_saw_browse_enabled          = FALSE;
static BOOL          g_saw_pre_commit_ok           = FALSE;
static BOOL          g_saw_recursive_busy          = FALSE;
static WCHAR         g_driver_body[2][512];

static void arm_hook(int mode, HWND owner, const WCHAR *disk_path, int accept_index) {
    g_mode                      = mode;
    g_owner_check               = owner;
    g_disk_path                 = disk_path;
    g_accept_index              = accept_index;
    g_check_pre_commit          = FALSE;
    g_check_recursive           = FALSE;
    g_disk_shown                = 0;
    g_driver_shown              = 0;
    g_saw_owner_disabled_disk   = FALSE;
    g_saw_owner_disabled_driver = FALSE;
    g_saw_browse_enabled        = FALSE;
    g_saw_pre_commit_ok         = FALSE;
    g_saw_recursive_busy        = FALSE;
    g_driver_body[0][0]         = 0;
    g_driver_body[1][0]         = 0;
    g_armed                     = TRUE;
}

static LRESULT CALLBACK guest_cwp_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_armed) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;
        if (cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            HWND hdlg = cwp->hwnd;
            BOOL is_disk = (g_GetDlgItem(hdlg, G_IDC_PATH_EDIT) != NULL
                            && g_GetDlgItem(hdlg, G_IDC_BROWSE) != NULL);
            BOOL is_driver = (g_GetDlgItem(hdlg, G_IDC_BODY_STATIC) != NULL
                              && g_GetDlgItem(hdlg, IDYES) != NULL);

            if (is_disk) {
                g_disk_shown++;
                if (g_owner_check != NULL) {
                    g_saw_owner_disabled_disk = !g_IsWindowEnabled(g_owner_check);
                }
                HWND hbrowse = g_GetDlgItem(hdlg, G_IDC_BROWSE);
                g_saw_browse_enabled = (hbrowse != NULL && g_IsWindowEnabled(hbrowse));

                if (g_mode == MODE_CANCEL_DISK) {
                    g_PostMessageW(g_GetDlgItem(hdlg, IDCANCEL), G_BM_CLICK, 0, 0);
                } else if (g_mode == MODE_DELETE_DEV_IN_DISK) {
                    g_SetupDiDeleteDeviceInfo(g_hook_set, g_hook_dev);
                    g_SetDlgItemTextW(hdlg, G_IDC_PATH_EDIT, g_disk_path);
                    g_PostMessageW(g_GetDlgItem(hdlg, IDOK), G_BM_CLICK, 0, 0);
                } else {
                    g_SetDlgItemTextW(hdlg, G_IDC_PATH_EDIT, g_disk_path);
                    g_PostMessageW(g_GetDlgItem(hdlg, IDOK), G_BM_CLICK, 0, 0);
                }
            } else if (is_driver) {
                int idx = g_driver_shown++;
                if (g_owner_check != NULL) {
                    g_saw_owner_disabled_driver = !g_IsWindowEnabled(g_owner_check);
                }
                HWND lbl = g_GetDlgItem(hdlg, G_IDC_BODY_STATIC);
                if (lbl != NULL && idx < 2) {
                    g_GetWindowTextW(lbl, g_driver_body[idx], 511);
                }

                if (idx == 0 && g_check_pre_commit) {
                    G_SP_DEVINSTALL_PARAMS_W cur_p;
                    memset(&cur_p, 0, sizeof(cur_p));
                    cur_p.cbSize = (DWORD)sizeof(cur_p);
                    G_SP_DRVINFO_DATA_W cur_d;
                    memset(&cur_d, 0, sizeof(cur_d));
                    cur_d.cbSize = (DWORD)sizeof(cur_d);
                    if (g_SetupDiGetDeviceInstallParamsW(g_hook_set, NULL, &cur_p)
                        && g_SetupDiGetSelectedDriverW(g_hook_set, NULL, &cur_d)
                        && wcscmp(cur_p.DriverPath, g_expect_pre_path) == 0
                        && wcscmp(cur_d.Description, g_expect_pre_desc) == 0)
                    {
                        g_saw_pre_commit_ok = TRUE;
                    }
                }

                if (idx == 0 && g_check_recursive) {
                    BOOL rec = g_SetupDiSelectOEMDrv(g_owner_check, g_hook_set, NULL);
                    if (!rec && GetLastError() == G_ERROR_BUSY) {
                        g_saw_recursive_busy = TRUE;
                    }
                }

                int btn_id = IDCANCEL;
                if (g_mode == MODE_PICK_AND_SELECT) {
                    btn_id = (idx == g_accept_index) ? IDYES : IDNO;
                } else if (g_mode == MODE_PICK_AND_CANCEL_DRIVER) {
                    btn_id = (idx == 0) ? IDNO : IDCANCEL;
                } else if (g_mode == MODE_MUTATE_SEL_IN_DRIVER) {
                    g_SetupDiSetSelectedDriverW(g_hook_set, NULL, NULL);
                    btn_id = IDYES;
                } else if (g_mode == MODE_DESTROY_SET_IN_DRIVER) {
                    g_SetupDiDestroyDeviceInfoList(g_hook_set);
                    btn_id = IDYES;
                }
                g_PostMessageW(g_GetDlgItem(hdlg, btn_id), G_BM_CLICK, 0, 0);
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

typedef struct {
    HANDLE ready_ev;
    HANDLE done_ev;
    HWND   hwnd;
} ForeignWndCtx;

static DWORD WINAPI foreign_window_thread(LPVOID param) {
    ForeignWndCtx *ctx = (ForeignWndCtx *)param;
    ctx->hwnd = g_CreateWindowExW(
        0, L"Static", L"ForeignOwner275", WS_POPUP,
        0, 0, 80, 30, NULL, NULL, NULL, NULL
    );
    SetEvent(ctx->ready_ev);
    WaitForSingleObject(ctx->done_ev, 5000u);
    if (ctx->hwnd != NULL) {
        g_DestroyWindow(ctx->hwnd);
    }
    return 0;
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
    DWORD flags_ex,
    HWND parent,
    const WCHAR *driver_path
) {
    memset(p, 0, sizeof(*p));
    p->cbSize = (DWORD)sizeof(*p);
    p->Flags = flags;
    p->FlagsEx = flags_ex;
    p->hwndParent = parent;
    if (driver_path != NULL) {
        wcsncpy(p->DriverPath, driver_path, 259);
        p->DriverPath[259] = 0;
    }
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE sa  = LoadLibraryW(L"setupapi.dll");
    CHECK(k32 != NULL && u32 != NULL && adv != NULL && sa != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(adv) && is_port_builtin(sa));

    GET(sa, fn_SetupDiSelectOEMDrv, SetupDiSelectOEMDrv);
    GET(sa, fn_SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoList);
    GET(sa, fn_SetupDiDestroyDeviceInfoList, SetupDiDestroyDeviceInfoList);
    GET(sa, fn_SetupDiCreateDeviceInfoW, SetupDiCreateDeviceInfoW);
    GET(sa, fn_SetupDiRegisterDeviceInfo, SetupDiRegisterDeviceInfo);
    GET(sa, fn_SetupDiDeleteDeviceInfo, SetupDiDeleteDeviceInfo);
    GET(sa, fn_SetupDiRemoveDevice, SetupDiRemoveDevice);
    GET(sa, fn_SetupDiGetDeviceInstallParamsW, SetupDiGetDeviceInstallParamsW);
    GET(sa, fn_SetupDiGetDeviceInstallParamsA, SetupDiGetDeviceInstallParamsA);
    GET(sa, fn_SetupDiSetDeviceInstallParamsW, SetupDiSetDeviceInstallParamsW);
    GET(sa, fn_SetupDiBuildDriverInfoList, SetupDiBuildDriverInfoList);
    GET(sa, fn_SetupDiEnumDriverInfoW, SetupDiEnumDriverInfoW);
    GET(sa, fn_SetupDiGetDriverInfoDetailW, SetupDiGetDriverInfoDetailW);
    GET(sa, fn_SetupDiGetSelectedDriverW, SetupDiGetSelectedDriverW);
    GET(sa, fn_SetupDiSetSelectedDriverW, SetupDiSetSelectedDriverW);
    GET(sa, fn_SetupDiSetDeviceRegistryPropertyW, SetupDiSetDeviceRegistryPropertyW);
    GET(sa, fn_SetupDiCreateDevRegKeyW, SetupDiCreateDevRegKeyW);
    GET(sa, fn_SetupSetNonInteractiveMode, SetupSetNonInteractiveMode);

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_SetDlgItemTextW, SetDlgItemTextW);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);

    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegDeleteTreeW, RegDeleteTreeW);
    GET(adv, fn_RegDeleteValueW, RegDeleteValueW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    g_SetupDiSelectOEMDrv            = pSetupDiSelectOEMDrv;
    g_SetupDiDeleteDeviceInfo        = pSetupDiDeleteDeviceInfo;
    g_SetupDiDestroyDeviceInfoList   = pSetupDiDestroyDeviceInfoList;
    g_SetupDiGetDeviceInstallParamsW = pSetupDiGetDeviceInstallParamsW;
    g_SetupDiGetSelectedDriverW      = pSetupDiGetSelectedDriverW;
    g_SetupDiSetSelectedDriverW      = pSetupDiSetSelectedDriverW;

    g_CallNextHookEx                 = pCallNextHookEx;
    g_GetDlgItem                     = pGetDlgItem;
    g_GetWindowTextW                 = pGetWindowTextW;
    g_SetDlgItemTextW                = pSetDlgItemTextW;
    g_PostMessageW                   = pPostMessageW;
    g_IsWindowEnabled                = pIsWindowEnabled;
    g_CreateWindowExW                = pCreateWindowExW;
    g_DestroyWindow                  = pDestroyWindow;

    BOOL prev_non_interactive = pSetupSetNonInteractiveMode(FALSE);

    /* Stage guest-local INF fixtures under %TEMP%\pf_oem275_<pid>. */
    WCHAR tmp_dir[MAX_PATH] = {0};
    DWORD tmp_len = GetTempPathW(MAX_PATH, tmp_dir);
    CHECK(tmp_len > 0 && tmp_len < MAX_PATH - 80);
    while (tmp_len > 3 && tmp_dir[tmp_len - 1] == L'\\') {
        tmp_dir[--tmp_len] = 0;
    }

    WCHAR base_dir[MAX_PATH]   = {0};
    WCHAR seed_dir[MAX_PATH]   = {0};
    WCHAR multi_dir[MAX_PATH]  = {0};
    WCHAR multi_sl[MAX_PATH]   = {0};
    WCHAR single_dir[MAX_PATH] = {0};
    WCHAR wrong_dir[MAX_PATH]  = {0};
    WCHAR seed_inf[MAX_PATH]   = {0};
    WCHAR multi_inf[MAX_PATH]  = {0};
    WCHAR dev_inf[MAX_PATH]    = {0};
    WCHAR wrong_inf[MAX_PATH]  = {0};

    swprintf(base_dir,   MAX_PATH, L"%ls\\pf_oem275_%lu", tmp_dir, (unsigned long)GetCurrentProcessId());
    swprintf(seed_dir,   MAX_PATH, L"%ls\\Seed", base_dir);
    swprintf(multi_dir,  MAX_PATH, L"%ls\\Multi", base_dir);
    swprintf(multi_sl,   MAX_PATH, L"%ls\\Multi\\", base_dir);
    swprintf(single_dir, MAX_PATH, L"%ls\\Single", base_dir);
    swprintf(wrong_dir,  MAX_PATH, L"%ls\\Wrong", base_dir);
    swprintf(seed_inf,   MAX_PATH, L"%ls\\seed.inf", seed_dir);
    swprintf(multi_inf,  MAX_PATH, L"%ls\\oem_multi.inf", multi_dir);
    swprintf(dev_inf,    MAX_PATH, L"%ls\\device.inf", single_dir);
    swprintf(wrong_inf,  MAX_PATH, L"%ls\\hid.inf", wrong_dir);

    CreateDirectoryW(base_dir, NULL);
    CHECK(CreateDirectoryW(seed_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(multi_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(single_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(wrong_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    const char *seed_text =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Oem275Guest\r\n"
        "ClassGUID={7a4c2750-19b4-4e28-8c31-90a275000002}\r\n"
        "Provider=\"SeedProvider\"\r\n"
        "DriverVer=01/10/2025,1.0.0.1\r\n"
        "[Manufacturer]\r\n"
        "\"SeedMfg\"=Models0,NTamd64\r\n"
        "[Models0.NTamd64]\r\n"
        "\"Seed Guest Driver\"=SeedSec,ROOT\\OEM275G_SEED\r\n"
        "[SeedSec.NTamd64]\r\n";

    const char *multi_text =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Oem275Guest\r\n"
        "ClassGUID={7a4c2750-19b4-4e28-8c31-90a275000002}\r\n"
        "Provider=\"OemProvider\"\r\n"
        "DriverVer=03/15/2025,4.5.6.7\r\n"
        "[Manufacturer]\r\n"
        "\"AlphaMfg\"=Models0,NTamd64\r\n"
        "\"BetaMfg\"=Models1,NTamd64\r\n"
        "[Models0.NTamd64]\r\n"
        "\"Alpha OEM Driver\"=AlphaSec,ROOT\\OEM275G_ALPHA\r\n"
        "[AlphaSec.NTamd64]\r\n"
        "[Models1.NTamd64]\r\n"
        "\"Beta OEM Driver\"=BetaSec,ROOT\\OEM275G_BETA\r\n"
        "[BetaSec.NTamd64]\r\n";

    const char *dev_text =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=Oem275Guest\r\n"
        "ClassGUID={7a4c2750-19b4-4e28-8c31-90a275000002}\r\n"
        "Provider=\"DeviceProvider\"\r\n"
        "DriverVer=04/20/2025,5.6.7.8\r\n"
        "[Manufacturer]\r\n"
        "\"DevMfg\"=Models0,NTamd64\r\n"
        "\"DevMfg\"=Models1,NTamd64\r\n"
        "[Models0.NTamd64]\r\n"
        "\"Unrelated Model\"=UnrelSec,ROOT\\OEM275G_OTHER\r\n"
        "[UnrelSec.NTamd64]\r\n"
        "[Models1.NTamd64]\r\n"
        "\"Matched Device Driver\"=MatchSec,ROOT\\OEM275G_MATCH\r\n"
        "[MatchSec.NTamd64]\r\n";

    const char *wrong_text =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "Class=HIDClass\r\n"
        "ClassGUID={745a17a0-74d3-11d0-b6fe-00a0c90f57da}\r\n"
        "Provider=\"HidProvider\"\r\n"
        "[Manufacturer]\r\n"
        "\"HidMfg\"=Models0,NTamd64\r\n"
        "[Models0.NTamd64]\r\n"
        "\"HID Model\"=HidSec,HID\\VID_0001&PID_0001\r\n"
        "[HidSec.NTamd64]\r\n";

    CHECK(write_ascii_file(seed_inf, seed_text));
    CHECK(write_ascii_file(multi_inf, multi_text));
    CHECK(write_ascii_file(dev_inf, dev_text));
    CHECK(write_ascii_file(wrong_inf, wrong_text));

    /* --------------------------------------------------------------------- */
    /* 1. Negative, guard-page, parent, quiet, installer & flag gates        */
    /* --------------------------------------------------------------------- */
    CHECK(pSetupDiSelectOEMDrv(NULL, NULL, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);
    CHECK(pSetupDiSelectOEMDrv(NULL, INVALID_HANDLE_VALUE, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);

    HANDLE classless = pSetupDiCreateDeviceInfoList(NULL, NULL);
    CHECK(classless != INVALID_HANDLE_VALUE);
    CHECK(pSetupDiSelectOEMDrv(NULL, classless, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_NO_ASSOCIATED_CLASS);
    CHECK(pSetupDiDestroyDeviceInfoList(classless));

    HANDLE set = pSetupDiCreateDeviceInfoList(&G_SYNTH_CLASS, NULL);
    CHECK(set != INVALID_HANDLE_VALUE);

    G_SP_DEVINFO_DATA bad_dev;
    memset(&bad_dev, 0, sizeof(bad_dev));
    bad_dev.cbSize = 28u;
    CHECK(pSetupDiSelectOEMDrv(NULL, set, &bad_dev) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    bad_dev.cbSize = (DWORD)sizeof(bad_dev);
    CHECK(pSetupDiSelectOEMDrv(NULL, set, &bad_dev) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* 0x4000-stride PAGE_NOACCESS and PAGE_READONLY guard checks. */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(pSetupDiSelectOEMDrv(NULL, set, guard) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(pSetupDiSelectOEMDrv(NULL, set, guard - 16) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    G_SP_DEVINFO_DATA ro_dev;
    memset(&ro_dev, 0, sizeof(ro_dev));
    ro_dev.cbSize = (DWORD)sizeof(ro_dev);
    CHECK(pSetupDiCreateDeviceInfoW(set, L"OEM275GRO", &G_SYNTH_CLASS, NULL, NULL, G_DICD_GENERATE_ID, &ro_dev));
    memcpy(pages, &ro_dev, sizeof(ro_dev));
    CHECK(VirtualProtect(pages, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(pSetupDiSelectOEMDrv(NULL, set, pages) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_USER_BUFFER);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));

    /* Invalid hwndParent via arg1 and via SP_DEVINSTALL_PARAMS. */
    CHECK(pSetupDiSelectOEMDrv((HWND)(uintptr_t)0xDEADBEEFu, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    G_SP_DEVINSTALL_PARAMS_W params_w;
    init_install_params_w(&params_w, 0u, 0u, (HWND)(uintptr_t)0xDEADBEEFu, multi_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK(pSetupDiSelectOEMDrv(NULL, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    /* Cross-thread hwndParent -> ERROR_WINDOW_OF_OTHER_THREAD. */
    ForeignWndCtx fctx;
    fctx.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    fctx.done_ev  = CreateEventW(NULL, TRUE, FALSE, NULL);
    fctx.hwnd     = NULL;
    CHECK(fctx.ready_ev != NULL && fctx.done_ev != NULL);
    HANDLE fthr = CreateThread(NULL, 0, foreign_window_thread, &fctx, 0, NULL);
    CHECK(fthr != NULL);
    CHECK(WaitForSingleObject(fctx.ready_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(fctx.hwnd != NULL);
    CHECK(pSetupDiSelectOEMDrv(fctx.hwnd, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_WINDOW_OF_OTHER_THREAD);
    SetEvent(fctx.done_ev);
    CHECK(WaitForSingleObject(fthr, 5000u) == WAIT_OBJECT_0);
    CloseHandle(fthr);
    CloseHandle(fctx.ready_ev);
    CloseHandle(fctx.done_ev);

    /* Headless without any guest hook -> 1459. */
    init_install_params_w(&params_w, 0u, 0u, NULL, multi_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK(pSetupDiSelectOEMDrv(NULL, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    HWND param_owner = pCreateWindowExW(
        0, L"Static", L"ParamOwner275", WS_POPUP,
        0, 0, 100, 40, NULL, NULL, NULL, NULL
    );
    HWND arg_owner = pCreateWindowExW(
        0, L"Static", L"ArgOwner275", WS_POPUP,
        0, 0, 100, 40, NULL, NULL, NULL, NULL
    );
    CHECK(param_owner != NULL && arg_owner != NULL);

    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)guest_cwp_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    /* Quiet / NonInteractiveMode / DI_NODI_DEFAULTACTION / unsupported flags. */
    pSetupSetNonInteractiveMode(TRUE);
    arm_hook(MODE_CANCEL_DISK, arg_owner, NULL, 0);
    CHECK(pSetupDiSelectOEMDrv(arg_owner, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    g_armed = FALSE;
    CHECK(g_disk_shown == 0);
    pSetupSetNonInteractiveMode(FALSE);

    init_install_params_w(&params_w, G_DI_QUIETINSTALL, 0u, param_owner, multi_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    arm_hook(MODE_CANCEL_DISK, arg_owner, NULL, 0);
    CHECK(pSetupDiSelectOEMDrv(arg_owner, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    g_armed = FALSE;
    CHECK(g_disk_shown == 0);

    init_install_params_w(&params_w, G_DI_NODI_DEFAULTACTION, 0u, param_owner, multi_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    arm_hook(MODE_CANCEL_DISK, arg_owner, NULL, 0);
    CHECK(pSetupDiSelectOEMDrv(arg_owner, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_DI_DO_DEFAULT);
    g_armed = FALSE;
    CHECK(g_disk_shown == 0);

    init_install_params_w(&params_w, G_DI_USECI_SELECTSTRINGS, 0u, param_owner, multi_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK(pSetupDiSelectOEMDrv(NULL, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    init_install_params_w(&params_w, 0u, G_DI_FLAGSEX_DRIVERLIST_FROM_URL, param_owner, multi_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK(pSetupDiSelectOEMDrv(NULL, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    init_install_params_w(&params_w, 0u, G_DI_FLAGSEX_ALTPLATFORM_DRVSEARCH, param_owner, multi_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK(pSetupDiSelectOEMDrv(NULL, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    /* Class installer and class co-installer on global and device paths. */
    init_install_params_w(&params_w, 0u, 0u, param_owner, multi_dir);
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    {
        HKEY hcls = NULL;
        DWORD disp = 0;
        CHECK(pRegCreateKeyExW(
            HKEY_LOCAL_MACHINE, G_SYNTH_CLASS_SUBKEY, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hcls, &disp
        ) == ERROR_SUCCESS);
        const WCHAR ci_val[] = L"custom_ci.dll,ClassInstaller";
        CHECK(pRegSetValueExW(
            hcls, L"Installer32", 0, REG_SZ, (const BYTE *)ci_val, (DWORD)sizeof(ci_val)
        ) == ERROR_SUCCESS);
        CHECK(pRegCloseKey(hcls) == ERROR_SUCCESS);

        arm_hook(MODE_CANCEL_DISK, arg_owner, NULL, 0);
        CHECK(pSetupDiSelectOEMDrv(arg_owner, set, NULL) == FALSE);
        CHECK(GetLastError() == G_ERROR_CALL_NOT_IMPLEMENTED);
        g_armed = FALSE;
        CHECK(g_disk_shown == 0);

        CHECK(pRegDeleteTreeW(HKEY_LOCAL_MACHINE, G_SYNTH_CLASS_SUBKEY) == ERROR_SUCCESS);
    }

    CHECK(pSetupDiRegisterDeviceInfo(set, &ro_dev, 0u, NULL, NULL, NULL));
    HKEY hdrv = pSetupDiCreateDevRegKeyW(
        set, &ro_dev, G_DICS_FLAG_GLOBAL, 0u, G_DIREG_DRV, NULL, NULL
    );
    CHECK(hdrv == INVALID_HANDLE_VALUE && GetLastError() == 0xe0000204u);
    HKEY co_key = NULL;
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, L"SYSTEM\\CurrentControlSet\\Control\\CoDeviceInstallers",
        0, NULL, 0, KEY_ALL_ACCESS, NULL, &co_key, NULL) == ERROR_SUCCESS);
    const WCHAR co_name[] = L"{7a4c2750-19b4-4e28-8c31-90a275000002}";
    const WCHAR co_val[] = L"coinst.dll,Entry\0";
    CHECK(pRegSetValueExW(
        co_key, co_name, 0, REG_MULTI_SZ, (const BYTE *)co_val, (DWORD)sizeof(co_val)
    ) == ERROR_SUCCESS);
    arm_hook(MODE_CANCEL_DISK, arg_owner, NULL, 0);
    CHECK(pSetupDiSelectOEMDrv(arg_owner, set, &ro_dev) == FALSE);
    CHECK(GetLastError() == G_ERROR_CALL_NOT_IMPLEMENTED);
    g_armed = FALSE;
    CHECK(g_disk_shown == 0);
    CHECK(pRegDeleteValueW(co_key, co_name) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(co_key) == ERROR_SUCCESS);
    CHECK(pSetupDiRemoveDevice(set, &ro_dev));

    /* --------------------------------------------------------------------- */
    /* 2. Positive staged flows, global, per-device, parent & revalidation   */
    /* --------------------------------------------------------------------- */
    init_install_params_w(
        &params_w,
        G_DI_ENUMSINGLEINF | G_DI_SHOWOEM | G_DI_COMPAT_FROM_CLASS,
        0u,
        param_owner,
        seed_inf
    );
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK(pSetupDiBuildDriverInfoList(set, NULL, G_SPDIT_CLASSDRIVER));
    G_SP_DRVINFO_DATA_W drv;
    memset(&drv, 0, sizeof(drv));
    drv.cbSize = (DWORD)sizeof(drv);
    CHECK(pSetupDiEnumDriverInfoW(set, NULL, G_SPDIT_CLASSDRIVER, 0u, &drv));
    CHECK(pSetupDiSetSelectedDriverW(set, NULL, &drv));

    /* 2a. Cancel at disk prompt preserves pre-existing state. */
    arm_hook(MODE_CANCEL_DISK, arg_owner, NULL, 0);
    CHECK(pSetupDiSelectOEMDrv(arg_owner, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_CANCELLED);
    g_armed = FALSE;
    CHECK(g_disk_shown == 1 && g_driver_shown == 0);
    CHECK(g_saw_owner_disabled_disk && g_saw_browse_enabled && pIsWindowEnabled(arg_owner));
    memset(&params_w, 0, sizeof(params_w));
    params_w.cbSize = (DWORD)sizeof(params_w);
    CHECK(pSetupDiGetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK(params_w.hwndParent == param_owner);
    CHECK(wcscmp(params_w.DriverPath, seed_inf) == 0);
    CHECK((params_w.Flags & G_DI_COMPAT_FROM_CLASS) != 0u);

    /* 2b. Wrong-class INF directory -> ERROR_DI_BAD_PATH, pre-existing state intact. */
    arm_hook(MODE_PICK_AND_SELECT, arg_owner, wrong_dir, 0);
    CHECK(pSetupDiSelectOEMDrv(arg_owner, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_DI_BAD_PATH);
    g_armed = FALSE;
    CHECK(g_disk_shown == 1 && g_driver_shown == 0);
    memset(&drv, 0, sizeof(drv));
    drv.cbSize = (DWORD)sizeof(drv);
    CHECK(pSetupDiGetSelectedDriverW(set, NULL, &drv));
    CHECK(wcscmp(drv.Description, L"Seed Guest Driver") == 0);

    /* 2c. Cancel at driver dialog proves staged-only (no premature commit). */
    g_hook_set = set;
    g_expect_pre_path = seed_inf;
    g_expect_pre_desc = L"Seed Guest Driver";
    arm_hook(MODE_PICK_AND_CANCEL_DRIVER, arg_owner, multi_dir, 0);
    g_check_pre_commit = TRUE;
    CHECK(pSetupDiSelectOEMDrv(arg_owner, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_CANCELLED);
    g_armed = FALSE;
    CHECK(g_disk_shown == 1 && g_driver_shown == 2);
    CHECK(g_saw_pre_commit_ok && g_saw_owner_disabled_driver && pIsWindowEnabled(arg_owner));
    memset(&drv, 0, sizeof(drv));
    drv.cbSize = (DWORD)sizeof(drv);
    CHECK(pSetupDiGetSelectedDriverW(set, NULL, &drv));
    CHECK(wcscmp(drv.Description, L"Seed Guest Driver") == 0);

    /* 2d. Global acceptance of #2 ("Beta OEM Driver") with arg_owner override,
     *     DI_NOBROWSE check, and recursive ERROR_BUSY check inside modal hook. */
    init_install_params_w(
        &params_w,
        G_DI_ENUMSINGLEINF | G_DI_SHOWOEM | G_DI_COMPAT_FROM_CLASS | G_DI_NOBROWSE,
        0u,
        param_owner,
        seed_inf
    );
    CHECK(pSetupDiSetDeviceInstallParamsW(set, NULL, &params_w));
    arm_hook(MODE_PICK_AND_SELECT, arg_owner, multi_sl, 1);
    g_check_recursive = TRUE;
    CHECK(pSetupDiSelectOEMDrv(arg_owner, set, NULL) == TRUE);
    CHECK(GetLastError() == 0u);
    g_armed = FALSE;
    CHECK(g_disk_shown == 1 && g_driver_shown == 2);
    CHECK(!g_saw_browse_enabled && g_saw_owner_disabled_disk && g_saw_owner_disabled_driver);
    CHECK(g_saw_recursive_busy && pIsWindowEnabled(arg_owner));
    CHECK(wcsstr(g_driver_body[0], L"Alpha OEM Driver") != NULL);
    CHECK(wcsstr(g_driver_body[1], L"Beta OEM Driver") != NULL);

    memset(&params_w, 0, sizeof(params_w));
    params_w.cbSize = (DWORD)sizeof(params_w);
    CHECK(pSetupDiGetDeviceInstallParamsW(set, NULL, &params_w));
    CHECK(params_w.hwndParent == param_owner);
    CHECK(wcscmp(params_w.DriverPath, multi_dir) == 0);
    CHECK((params_w.Flags & G_DI_ENUMSINGLEINF) == 0u);
    CHECK((params_w.Flags & G_DI_COMPAT_FROM_CLASS) == 0u);
    CHECK((params_w.Flags & G_DI_SHOWOEM) != 0u);
    CHECK((params_w.Flags & (G_DI_DIDCLASS | G_DI_MULTMFGS)) == (G_DI_DIDCLASS | G_DI_MULTMFGS));
    CHECK((params_w.Flags & G_DI_DIDCOMPAT) == 0u);

    G_SP_DEVINSTALL_PARAMS_A params_a;
    memset(&params_a, 0, sizeof(params_a));
    params_a.cbSize = (DWORD)sizeof(params_a);
    CHECK(pSetupDiGetDeviceInstallParamsA(set, NULL, &params_a));
    CHECK(params_a.DriverPath[0] != 0);

    memset(&drv, 0, sizeof(drv));
    drv.cbSize = (DWORD)sizeof(drv);
    CHECK(pSetupDiGetSelectedDriverW(set, NULL, &drv));
    CHECK(wcscmp(drv.Description, L"Beta OEM Driver") == 0);

    BYTE detail_raw[2048];
    memset(detail_raw, 0, sizeof(detail_raw));
    G_SP_DRVINFO_DETAIL_DATA_W *detail = (G_SP_DRVINFO_DETAIL_DATA_W *)detail_raw;
    detail->cbSize = (DWORD)sizeof(*detail);
    DWORD needed = 0;
    CHECK(pSetupDiGetDriverInfoDetailW(set, NULL, &drv, detail, (DWORD)sizeof(detail_raw), &needed));
    CHECK(wcscmp(detail->SectionName, L"BetaSec") == 0);
    CHECK(_wcsicmp(detail->InfFileName, multi_inf) == 0);

    /* 2e. Per-device odd (+1) unaligned SP_DEVINFO_DATA with zeroed ClassGuid + HardwareID
     *     prefers matching COMPAT driver from single .inf and keeps global scope separate. */
    BYTE dev_raw[34];
    memset(dev_raw, 0xAA, sizeof(dev_raw));
    BYTE *dev_ptr = dev_raw + 1;
    DWORD cb32 = 32u;
    memcpy(dev_ptr, &cb32, sizeof(cb32));
    CHECK(pSetupDiCreateDeviceInfoW(
        set, L"OEM275GDEV", &G_SYNTH_CLASS, L"Guest OEM275 Device",
        param_owner, G_DICD_GENERATE_ID, dev_ptr
    ));
    CHECK(pSetupDiRegisterDeviceInfo(set, dev_ptr, 0u, NULL, NULL, NULL));
    const WCHAR hwid[] = L"ROOT\\OEM275G_MATCH\0";
    CHECK(pSetupDiSetDeviceRegistryPropertyW(
        set, dev_ptr, G_SPDRP_HARDWAREID, (const BYTE *)hwid, (DWORD)sizeof(hwid)
    ));
    memset(dev_ptr + 4, 0, 16);

    arm_hook(MODE_PICK_AND_SELECT, param_owner, dev_inf, 0);
    CHECK(pSetupDiSelectOEMDrv(NULL, set, dev_ptr) == TRUE);
    CHECK(GetLastError() == 0u);
    g_armed = FALSE;
    CHECK(g_disk_shown == 1 && g_driver_shown == 1);
    CHECK(g_saw_owner_disabled_disk && g_saw_owner_disabled_driver);
    CHECK(wcsstr(g_driver_body[0], L"Matched Device Driver") != NULL);
    CHECK(dev_raw[0] == 0xAAu && dev_raw[33] == 0xAAu);
    CHECK(memcmp(dev_ptr + 4, &G_SYNTH_CLASS, sizeof(G_SYNTH_CLASS)) == 0);

    memset(&params_w, 0, sizeof(params_w));
    params_w.cbSize = (DWORD)sizeof(params_w);
    CHECK(pSetupDiGetDeviceInstallParamsW(set, dev_ptr, &params_w));
    CHECK(wcscmp(params_w.DriverPath, dev_inf) == 0);
    CHECK((params_w.Flags & G_DI_ENUMSINGLEINF) != 0u);
    CHECK((params_w.Flags & (G_DI_DIDCLASS | G_DI_DIDCOMPAT)) == (G_DI_DIDCLASS | G_DI_DIDCOMPAT));

    memset(&drv, 0, sizeof(drv));
    drv.cbSize = (DWORD)sizeof(drv);
    CHECK(pSetupDiGetSelectedDriverW(set, dev_ptr, &drv));
    CHECK(wcscmp(drv.Description, L"Matched Device Driver") == 0);

    /* Global scope remains untouched. */
    memset(&drv, 0, sizeof(drv));
    drv.cbSize = (DWORD)sizeof(drv);
    CHECK(pSetupDiGetSelectedDriverW(set, NULL, &drv));
    CHECK(wcscmp(drv.Description, L"Beta OEM Driver") == 0);

    /* 2f. Revalidation detects re-entrant selection clear, device delete, and set destroy. */
    g_hook_set = set;
    arm_hook(MODE_MUTATE_SEL_IN_DRIVER, arg_owner, multi_dir, 0);
    CHECK(pSetupDiSelectOEMDrv(arg_owner, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    g_armed = FALSE;
    CHECK(g_disk_shown == 1 && g_driver_shown == 1);
    CHECK(pSetupDiGetSelectedDriverW(set, NULL, &drv) == FALSE);

    CHECK(pSetupDiRemoveDevice(set, dev_ptr));
    G_SP_DEVINFO_DATA del_dev;
    memset(&del_dev, 0, sizeof(del_dev));
    del_dev.cbSize = (DWORD)sizeof(del_dev);
    CHECK(pSetupDiCreateDeviceInfoW(set, L"OEM275GDEL", &G_SYNTH_CLASS, NULL, param_owner, G_DICD_GENERATE_ID, &del_dev));
    g_hook_set = set;
    g_hook_dev = &del_dev;
    arm_hook(MODE_DELETE_DEV_IN_DISK, arg_owner, multi_dir, 0);
    CHECK(pSetupDiSelectOEMDrv(arg_owner, set, &del_dev) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    g_armed = FALSE;
    CHECK(g_disk_shown == 1 && g_driver_shown == 0);

    arm_hook(MODE_DESTROY_SET_IN_DRIVER, arg_owner, multi_dir, 0);
    CHECK(pSetupDiSelectOEMDrv(arg_owner, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);
    g_armed = FALSE;
    CHECK(g_disk_shown == 1 && g_driver_shown == 1);

    CHECK(pSetupDiSelectOEMDrv(NULL, set, NULL) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);

    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(arg_owner));
    CHECK(pDestroyWindow(param_owner));
    pSetupSetNonInteractiveMode(prev_non_interactive);

    DeleteFileW(wrong_inf);
    DeleteFileW(dev_inf);
    DeleteFileW(multi_inf);
    DeleteFileW(seed_inf);
    RemoveDirectoryW(wrong_dir);
    RemoveDirectoryW(single_dir);
    RemoveDirectoryW(multi_dir);
    RemoveDirectoryW(seed_dir);
    RemoveDirectoryW(base_dir);

    CHECK(FreeLibrary(sa));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(u32));
    puts("PASS zero_oem275");
    return 0;
}
