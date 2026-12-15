/* Dynamic Win64 guest test for mpr.dll!WNetPropertyDialogA, matching
 * WNetGetCapabilities/WNetGetCaps(WNNC_DIALOG), and WNetGetPropertyTextA.
 *
 * Exercises:
 *   - Built-in resolution of mpr.dll!WNetPropertyDialogA + matching
 *     WNNC_DIALOG capability bit (WNNC_DLG_PROPERTYDIALOG = 0x20, without
 *     WNNC_DLG_PERMISSIONEDITOR = 0x100) and WNetGetPropertyTextA ("Network..."
 *     for buttons 1/11, empty string for higher valid slots 2/12)
 *   - Exact 5-argument Win64 ABI and negative / guard-page validation:
 *       * nType != WNTYPE_FILE -> ERROR_NOT_SUPPORTED
 *       * invalid nPropSel / mismatched iButtonDlg -> ERROR_INVALID_PARAMETER
 *       * bogus owner HWND -> ERROR_INVALID_HANDLE
 *       * cross-thread owner HWND -> ERROR_WINDOW_OF_OTHER_THREAD (1408)
 *       * NULL / guard-page-straddling lpszName -> ERROR_INVALID_ADDRESS
 *       * relative path, share-escaping "..", unclosed quote -> ERROR_INVALID_PARAMETER
 *       * unmapped drive, unconnected UNC, print mapping -> ERROR_NOT_CONNECTED
 *       * higher valid File Manager slots (2 / 12) -> ERROR_NOT_SUPPORTED
 *       * headless refusal without hook -> ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION (1459)
 *         (zero auto-acceptance, zero simulated cancellation)
 *   - Real guest-local modal interactive read-only Win32 dialog via
 *     WH_CALLWNDPROC hook (zero host UI, zero network, zero credentials):
 *       * single live mapped drive (WNPS_FILE, button 1, real owner HWND):
 *         verifies modal owner disable/re-enable, read-only rows, zero
 *         credential leakage, and genuine IDOK acceptance -> NO_ERROR
 *       * live deviceless UNC directory (WNPS_DIR, button 1, unaligned +1 path)
 *       * multi-selection (WNPS_MULT, button 11, quoted drive + deviceless UNC)
 *       * genuine cancellation via IDCANCEL and WM_CLOSE -> ERROR_CANCELLED
 *       * same-thread reentrant call -> ERROR_BUSY (170)
 *       * callback revalidation: owner DestroyWindow -> ERROR_INVALID_HANDLE,
 *         drive disconnect (remembered) -> ERROR_CONNECTION_UNAVAIL,
 *         drive unmap / remap to different share -> ERROR_NOT_CONNECTED
 *       * dialog hardening: listbox replacement in init/open -> ERROR_INVALID_DATA,
 *         SW_HIDE + IDOK spoof -> ERROR_CANCELLED, cancel in init -> ERROR_CANCELLED,
 *         forged EndDialog(IDOK) -> ERROR_INVALID_DATA
 */
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <winnetwk.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define TEST_WNNC_DIALOG                         0x00000008u
#define TEST_WNNC_DLG_PROPERTYDIALOG             0x00000020u
#define TEST_WNNC_DLG_PERMISSIONEDITOR           0x00000100u

#define TEST_WNTYPE_DRIVE                        1u
#define TEST_WNTYPE_FILE                         2u
#define TEST_WNTYPE_PRINTER                      3u
#define TEST_WNPS_FILE                           0u
#define TEST_WNPS_DIR                            1u
#define TEST_WNPS_MULT                           2u

#define G_ERROR_INVALID_DATA                     13u
#define G_ERROR_BUSY                             170u
#define G_ERROR_WINDOW_OF_OTHER_THREAD           1408u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_WH_CALLWNDPROC                         4
#define G_WM_CLOSE                               0x0010u
#define G_WM_SHOWWINDOW                          0x0018u
#define G_WM_COMMAND                             0x0111u
#define G_BM_CLICK                               0x00F5u

#define G_LB_ADDSTRING                           0x0180u
#define G_LB_GETTEXT                             0x0189u
#define G_LB_GETTEXTLEN                          0x018Au
#define G_LB_GETCOUNT                            0x018Bu
#define G_LBS_NOTIFY                             0x0001u

#define G_IDC_PROP_SUMMARY                       0x0401
#define G_IDC_PROP_DETAILS                       0x0402

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT Win64 size");

typedef DWORD (WINAPI *fn_WNetPropertyDialogA)(HWND, DWORD, DWORD, LPSTR, DWORD);
typedef DWORD (WINAPI *fn_WNetGetPropertyTextA)(DWORD, DWORD, LPSTR, LPSTR, DWORD, DWORD);
typedef DWORD (WINAPI *fn_WNetGetCapabilities)(DWORD);
typedef DWORD (WINAPI *fn_WNetGetCaps)(DWORD);
typedef DWORD (WINAPI *fn_WNetAddConnection2W)(LPNETRESOURCEW, LPCWSTR, LPCWSTR, DWORD);
typedef DWORD (WINAPI *fn_WNetCancelConnectionW)(LPCWSTR, BOOL);
typedef DWORD (WINAPI *fn_WNetCancelConnection2W)(LPCWSTR, DWORD, BOOL);
typedef DWORD (WINAPI *fn_WNetRestoreConnectionW)(HWND, LPCWSTR);

typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, HOOKPROC, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef HWND    (WINAPI *fn_GetParent)(HWND);
typedef BOOL    (WINAPI *fn_EndDialog)(HWND, INT_PTR);

static fn_WNetPropertyDialogA    g_WNetPropertyDialogA;
static fn_WNetAddConnection2W    g_WNetAddConnection2W;
static fn_WNetCancelConnectionW  g_WNetCancelConnectionW;
static fn_WNetCancelConnection2W g_WNetCancelConnection2W;

static fn_CallNextHookEx         g_CallNextHookEx;
static fn_GetDlgItem             g_GetDlgItem;
static fn_GetWindowTextW         g_GetWindowTextW;
static fn_SendMessageW           g_SendMessageW;
static fn_PostMessageW           g_PostMessageW;
static fn_IsWindowEnabled        g_IsWindowEnabled;
static fn_CreateWindowExW        g_CreateWindowExW;
static fn_DestroyWindow          g_DestroyWindow;
static fn_GetParent              g_GetParent;
static fn_EndDialog              g_EndDialog;

enum {
    ACT_CLICK_OK             = 0,
    ACT_CLICK_CANCEL         = 1,
    ACT_SEND_CLOSE           = 2,
    ACT_REENTRANT            = 3,
    ACT_DESTROY_OWNER_OK     = 4,
    ACT_DISCONNECT_DRIVE_OK  = 5,
    ACT_UNMAP_DRIVE_OK       = 6,
    ACT_REMAP_DRIVE_OK       = 7,
    ACT_REPLACE_LIST_INIT    = 8,
    ACT_REPLACE_LIST_OK      = 9,
    ACT_HIDE_OK_SPOOF        = 10,
    ACT_CANCEL_IN_INIT       = 11,
    ACT_FORGE_ENDDIALOG_OK   = 12,
    ACT_REMAP_SAME_OK        = 13
};

static volatile BOOL g_hook_armed        = FALSE;
static volatile BOOL g_hook_fired        = FALSE;
static volatile BOOL g_hook_nested_fired = FALSE;
static int           g_hook_action       = ACT_CLICK_OK;
static HWND          g_hook_owner_check  = NULL;

static WCHAR         g_cap_title[256];
static WCHAR         g_cap_summary[256];
static int           g_cap_count         = 0;
static WCHAR         g_cap_rows[16][256];
static BOOL          g_cap_owner_disabled = FALSE;
static DWORD         g_cap_reentrant_rc  = 0xFFFFFFFFu;

static void arm_hook(int action, HWND owner_check) {
    g_hook_fired         = FALSE;
    g_hook_nested_fired  = FALSE;
    g_hook_action        = action;
    g_hook_owner_check   = owner_check;
    g_cap_title[0]       = 0;
    g_cap_summary[0]     = 0;
    g_cap_count          = 0;
    g_cap_owner_disabled = FALSE;
    g_cap_reentrant_rc   = 0xFFFFFFFFu;
    memset(g_cap_rows, 0, sizeof(g_cap_rows));
    g_hook_armed         = TRUE;
}

static int rows_contain(const WCHAR *needle) {
    for (int i = 0; i < g_cap_count && i < 16; ++i) {
        if (wcsstr(g_cap_rows[i], needle) != NULL) {
            return 1;
        }
    }
    return 0;
}

static BOOL map_conn(
    WCHAR *local,
    WCHAR *remote,
    DWORD res_type,
    DWORD flags,
    LPCWSTR user,
    LPCWSTR pass
) {
    NETRESOURCEW nr;
    memset(&nr, 0, sizeof(nr));
    nr.dwType       = res_type;
    nr.lpLocalName  = local;
    nr.lpRemoteName = remote;
    return g_WNetAddConnection2W(&nr, pass, user, flags) == NO_ERROR;
}

static HWND make_owner_window(void) {
    HWND h = g_CreateWindowExW(
        0u, L"Static", L"Prop374 Owner", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL);
    return h;
}

static void replace_guest_listbox(HWND hdlg) {
    HWND old_list = g_GetDlgItem(hdlg, G_IDC_PROP_DETAILS);
    if (old_list != NULL) {
        g_DestroyWindow(old_list);
    }
    HWND nl = g_CreateWindowExW(
        0u, L"ListBox", L"", WS_CHILD | WS_VISIBLE | G_LBS_NOTIFY,
        10, 30, 268, 112, hdlg, (HMENU)(uintptr_t)G_IDC_PROP_DETAILS, NULL, NULL);
    if (nl != NULL) {
        g_SendMessageW(nl, G_LB_ADDSTRING, 0u, (LPARAM)L"Spoofed Row");
    }
}

static LRESULT CALLBACK guest_property_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_hook_armed) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;

        if (!g_hook_nested_fired) {
            if (g_hook_action == ACT_HIDE_OK_SPOOF && g_hook_fired
                && cwp->message == G_WM_SHOWWINDOW && cwp->wParam == 0u) {
                HWND hdlg = cwp->hwnd;
                HWND hok = g_GetDlgItem(hdlg, IDOK);
                g_hook_nested_fired = TRUE;
                if (hok != NULL) {
                    g_SendMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDOK, (LPARAM)hok);
                }
                return g_CallNextHookEx(NULL, code, wParam, lParam);
            }
            if (g_hook_action == ACT_CANCEL_IN_INIT && cwp->message == G_LB_ADDSTRING) {
                HWND hdlg = g_GetParent(cwp->hwnd);
                if (hdlg != NULL) {
                    HWND hcancel = g_GetDlgItem(hdlg, IDCANCEL);
                    HWND hok = g_GetDlgItem(hdlg, IDOK);
                    g_hook_fired = TRUE;
                    g_hook_nested_fired = TRUE;
                    g_SendMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDCANCEL, (LPARAM)hcancel);
                    if (hok != NULL) {
                        g_SendMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDOK, (LPARAM)hok);
                    }
                }
                return g_CallNextHookEx(NULL, code, wParam, lParam);
            }
            if (g_hook_action == ACT_REPLACE_LIST_INIT && cwp->message == G_LB_ADDSTRING) {
                HWND hdlg = g_GetParent(cwp->hwnd);
                if (hdlg != NULL) {
                    g_hook_fired = TRUE;
                    g_hook_nested_fired = TRUE;
                    replace_guest_listbox(hdlg);
                }
                return g_CallNextHookEx(NULL, code, wParam, lParam);
            }
        }

        if (!g_hook_fired && cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            HWND hdlg = cwp->hwnd;
            HWND hlist = g_GetDlgItem(hdlg, G_IDC_PROP_DETAILS);
            if (hlist != NULL) {
                g_hook_fired = TRUE;
                g_GetWindowTextW(hdlg, g_cap_title, 255);
                HWND hsum = g_GetDlgItem(hdlg, G_IDC_PROP_SUMMARY);
                if (hsum != NULL) {
                    g_GetWindowTextW(hsum, g_cap_summary, 255);
                }
                g_cap_count = (int)g_SendMessageW(hlist, G_LB_GETCOUNT, 0u, 0);
                for (int i = 0; i < g_cap_count && i < 16; ++i) {
                    LRESULT tlen = g_SendMessageW(hlist, G_LB_GETTEXTLEN, (WPARAM)i, 0);
                    if (tlen > 0 && tlen < 255) {
                        g_SendMessageW(hlist, G_LB_GETTEXT, (WPARAM)i, (LPARAM)g_cap_rows[i]);
                    }
                }
                if (g_hook_owner_check != NULL) {
                    g_cap_owner_disabled = !g_IsWindowEnabled(g_hook_owner_check);
                }

                HWND hok = g_GetDlgItem(hdlg, IDOK);
                HWND hcancel = g_GetDlgItem(hdlg, IDCANCEL);
                if (g_hook_action == ACT_CLICK_OK) {
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
                } else if (g_hook_action == ACT_CLICK_CANCEL || g_hook_action == ACT_HIDE_OK_SPOOF) {
                    if (hcancel != NULL) g_PostMessageW(hcancel, G_BM_CLICK, 0u, 0);
                } else if (g_hook_action == ACT_SEND_CLOSE) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0u, 0);
                } else if (g_hook_action == ACT_REENTRANT) {
                    char p[] = "V:\\docs\\notes.txt";
                    g_cap_reentrant_rc =
                        g_WNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, p, TEST_WNTYPE_FILE);
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
                } else if (g_hook_action == ACT_DESTROY_OWNER_OK) {
                    if (g_hook_owner_check != NULL) g_DestroyWindow(g_hook_owner_check);
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
                } else if (g_hook_action == ACT_DISCONNECT_DRIVE_OK) {
                    g_WNetCancelConnectionW(L"V:", TRUE);
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
                } else if (g_hook_action == ACT_UNMAP_DRIVE_OK) {
                    g_WNetCancelConnection2W(L"V:", CONNECT_UPDATE_PROFILE, TRUE);
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
                } else if (g_hook_action == ACT_REMAP_DRIVE_OK || g_hook_action == ACT_REMAP_SAME_OK) {
                    WCHAR drv[] = L"V:";
                    WCHAR other[] = L"\\\\prop374srv\\remapped";
                    WCHAR same[] = L"\\\\prop374srv\\alpha";
                    g_WNetCancelConnection2W(L"V:", CONNECT_UPDATE_PROFILE, TRUE);
                    map_conn(drv, g_hook_action == ACT_REMAP_SAME_OK ? same : other,
                             RESOURCETYPE_DISK, CONNECT_UPDATE_PROFILE, NULL, NULL);
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
                } else if (g_hook_action == ACT_REPLACE_LIST_OK) {
                    replace_guest_listbox(hdlg);
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
                } else if (g_hook_action == ACT_FORGE_ENDDIALOG_OK) {
                    g_EndDialog(hdlg, IDOK);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

typedef struct {
    HANDLE ready_ev;
    HANDLE done_ev;
    HWND   hwnd;
} CrossThreadOwnerCtx;

static DWORD WINAPI other_thread_owner_proc(LPVOID arg) {
    CrossThreadOwnerCtx *ctx = (CrossThreadOwnerCtx *)arg;
    ctx->hwnd = make_owner_window();
    SetEvent(ctx->ready_ev);
    WaitForSingleObject(ctx->done_ev, 5000u);
    if (ctx->hwnd != NULL) {
        g_DestroyWindow(ctx->hwnd);
        ctx->hwnd = NULL;
    }
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(k32 != NULL && u32 != NULL && mpr != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(mpr));

    GET(mpr, fn_WNetPropertyDialogA, WNetPropertyDialogA);
    GET(mpr, fn_WNetGetPropertyTextA, WNetGetPropertyTextA);
    GET(mpr, fn_WNetGetCapabilities, WNetGetCapabilities);
    GET(mpr, fn_WNetGetCaps, WNetGetCaps);
    GET(mpr, fn_WNetAddConnection2W, WNetAddConnection2W);
    GET(mpr, fn_WNetCancelConnectionW, WNetCancelConnectionW);
    GET(mpr, fn_WNetCancelConnection2W, WNetCancelConnection2W);
    GET(mpr, fn_WNetRestoreConnectionW, WNetRestoreConnectionW);

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_SendMessageW, SendMessageW);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_GetParent, GetParent);
    GET(u32, fn_EndDialog, EndDialog);

    g_WNetPropertyDialogA    = pWNetPropertyDialogA;
    g_WNetAddConnection2W    = pWNetAddConnection2W;
    g_WNetCancelConnectionW  = pWNetCancelConnectionW;
    g_WNetCancelConnection2W = pWNetCancelConnection2W;
    g_CallNextHookEx         = pCallNextHookEx;
    g_GetDlgItem             = pGetDlgItem;
    g_GetWindowTextW         = pGetWindowTextW;
    g_SendMessageW           = pSendMessageW;
    g_PostMessageW           = pPostMessageW;
    g_IsWindowEnabled        = pIsWindowEnabled;
    g_CreateWindowExW        = pCreateWindowExW;
    g_DestroyWindow          = pDestroyWindow;
    g_GetParent              = pGetParent;
    g_EndDialog              = pEndDialog;

    /* 1. Capability bits advertise property dialog support and omit permission editor. */
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, NULL, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_ADDRESS);
    DWORD dlg_caps = pWNetGetCapabilities(TEST_WNNC_DIALOG);
    CHECK(pWNetGetCaps(TEST_WNNC_DIALOG) == dlg_caps);
    CHECK((dlg_caps & TEST_WNNC_DLG_PROPERTYDIALOG) != 0u);
    CHECK((dlg_caps & TEST_WNNC_DLG_PERMISSIONEDITOR) == 0u);

    /* 2. Establish guest-local live mapped drive, deviceless UNC, and print device. */
    WCHAR drv_v[]     = L"V:";
    WCHAR share_a[]   = L"\\\\prop374srv\\alpha";
    WCHAR share_unc[] = L"\\\\prop374srv\\deviceless";
    WCHAR drv_lpt[]   = L"LPT2";
    WCHAR share_prt[] = L"\\\\prop374srv\\printer";

    CHECK(map_conn(drv_v, share_a, RESOURCETYPE_DISK, CONNECT_UPDATE_PROFILE,
                   L"SecretUser374", L"SecretPass374"));
    CHECK(map_conn(NULL, share_unc, RESOURCETYPE_DISK, 0u, NULL, NULL));
    CHECK(map_conn(drv_lpt, share_prt, RESOURCETYPE_PRINT, 0u, NULL, NULL));

    char path_v[]          = "V:\\docs\\notes.txt";
    char path_unc[]        = "\\\\prop374srv\\deviceless\\sub";
    char path_mult[]       = "\"V:\\docs\\my doc.txt\" \\\\prop374srv\\deviceless\\c.txt";
    char path_q[]          = "Q:\\local.txt";
    char path_unconn_unc[] = "\\\\nosuch374\\share\\file.txt";
    char path_rel[]        = "relative\\file.txt";
    char path_escape[]     = "\\\\prop374srv\\alpha\\..\\secret";
    char path_unclosed[]   = "\"V:\\docs\\a.txt";
    char path_print_dev[]  = "LPT2";
    char path_print_unc[]  = "\\\\prop374srv\\printer\\job.txt";

    /* 3. Matching WNetGetPropertyTextA checks with unaligned +1 buffer and sentinels. */
    BYTE raw[24];
    memset(raw, 0x5A, sizeof(raw));
    LPSTR btn = (LPSTR)(raw + 1);

    CHECK(pWNetGetPropertyTextA(1u, TEST_WNPS_FILE, path_v, btn, 10u, TEST_WNTYPE_FILE) ==
          ERROR_MORE_DATA);
    CHECK(pWNetGetPropertyTextA(11u, TEST_WNPS_FILE, path_v, btn, 16u, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pWNetGetPropertyTextA(1u, TEST_WNPS_MULT, path_mult, btn, 16u, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pWNetGetPropertyTextA(1u, TEST_WNPS_FILE, path_unconn_unc, btn, 16u, TEST_WNTYPE_FILE) ==
          ERROR_NOT_CONNECTED);
    for (size_t i = 0; i < sizeof(raw); ++i) CHECK(raw[i] == 0x5A);

    CHECK(pWNetGetPropertyTextA(1u, TEST_WNPS_FILE, path_v, btn, 16u, TEST_WNTYPE_FILE) ==
          NO_ERROR);
    CHECK(raw[0] == 0x5A && strcmp(btn, "Network...") == 0 && raw[12] == 0x5A);

    memset(raw, 0x5A, sizeof(raw));
    CHECK(pWNetGetPropertyTextA(1u, TEST_WNPS_DIR, path_unc, btn, 16u, TEST_WNTYPE_FILE) ==
          NO_ERROR);
    CHECK(strcmp(btn, "Network...") == 0);

    memset(raw, 0x5A, sizeof(raw));
    CHECK(pWNetGetPropertyTextA(11u, TEST_WNPS_MULT, path_mult, btn, 16u, TEST_WNTYPE_FILE) ==
          NO_ERROR);
    CHECK(strcmp(btn, "Network...") == 0);

    memset(raw, 0x5A, sizeof(raw));
    CHECK(pWNetGetPropertyTextA(2u, TEST_WNPS_FILE, path_v, btn, 16u, TEST_WNTYPE_FILE) ==
          NO_ERROR);
    CHECK(raw[0] == 0x5A && raw[1] == 0 && raw[2] == 0x5A);

    memset(raw, 0x5A, sizeof(raw));
    CHECK(pWNetGetPropertyTextA(12u, TEST_WNPS_MULT, path_mult, btn, 16u, TEST_WNTYPE_FILE) ==
          NO_ERROR);
    CHECK(raw[1] == 0 && raw[2] == 0x5A);

    /* 4. Pre-flight WNetPropertyDialogA validation & headless refusal (no hook). */
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_DRIVE) ==
          ERROR_NOT_SUPPORTED);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_PRINTER) ==
          ERROR_NOT_SUPPORTED);
    CHECK(pWNetPropertyDialogA(NULL, 1u, 9u, path_v, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pWNetPropertyDialogA(NULL, 0u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pWNetPropertyDialogA(NULL, 7u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pWNetPropertyDialogA(NULL, 11u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_MULT, path_mult, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pWNetPropertyDialogA(NULL, 17u, TEST_WNPS_MULT, path_mult, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);

    CHECK(pWNetPropertyDialogA((HWND)(uintptr_t)0x12345678u, 1u, TEST_WNPS_FILE, path_v,
                               TEST_WNTYPE_FILE) == ERROR_INVALID_HANDLE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    /* Cross-thread owner HWND must fail with ERROR_WINDOW_OF_OTHER_THREAD (1408). */
    CrossThreadOwnerCtx xctx;
    memset(&xctx, 0, sizeof(xctx));
    xctx.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    xctx.done_ev  = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(xctx.ready_ev != NULL && xctx.done_ev != NULL);
    HANDLE hthr = CreateThread(NULL, 0, other_thread_owner_proc, &xctx, 0, NULL);
    CHECK(hthr != NULL);
    CHECK(WaitForSingleObject(xctx.ready_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(xctx.hwnd != NULL);
    CHECK(pWNetPropertyDialogA(xctx.hwnd, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          G_ERROR_WINDOW_OF_OTHER_THREAD);
    CHECK(GetLastError() == G_ERROR_WINDOW_OF_OTHER_THREAD);
    SetEvent(xctx.done_ev);
    CHECK(WaitForSingleObject(hthr, 5000u) == WAIT_OBJECT_0);
    CloseHandle(hthr);
    CloseHandle(xctx.ready_ev);
    CloseHandle(xctx.done_ev);

    /* NULL and guard-page-straddling lpszName -> ERROR_INVALID_ADDRESS. */
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, NULL, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_ADDRESS);
    BYTE *guard_mem = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u,
                                           MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_mem != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard_mem + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    LPSTR straddle = (LPSTR)(guard_mem + PAGE_STRIDE - 4u);
    memcpy(straddle, "V:\\a", 4u);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, straddle, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_ADDRESS);
    CHECK(VirtualFree(guard_mem, 0u, MEM_RELEASE));

    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_rel, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_escape, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pWNetPropertyDialogA(NULL, 11u, TEST_WNPS_MULT, path_unclosed, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_q, TEST_WNTYPE_FILE) ==
          ERROR_NOT_CONNECTED);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_unconn_unc, TEST_WNTYPE_FILE) ==
          ERROR_NOT_CONNECTED);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_print_dev, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_PARAMETER);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_print_unc, TEST_WNTYPE_FILE) ==
          ERROR_NOT_CONNECTED);
    CHECK(pWNetPropertyDialogA(NULL, 2u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_NOT_SUPPORTED);
    CHECK(pWNetPropertyDialogA(NULL, 12u, TEST_WNPS_MULT, path_mult, TEST_WNTYPE_FILE) ==
          ERROR_NOT_SUPPORTED);

    /* Headless refusal without hook: must NOT auto-accept or simulate cancellation. */
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    /* 5. Install genuine WH_CALLWNDPROC guest hook and drive real modal dialogs. */
    HHOOK hook = pSetWindowsHookExW(G_WH_CALLWNDPROC, guest_property_hook,
                                    NULL, GetCurrentThreadId());
    CHECK(hook != NULL);

    HWND owner = make_owner_window();
    CHECK(owner != NULL);

    /* 5a. Positive single mapped drive with real owner + IDOK acceptance. */
    arm_hook(ACT_CLICK_OK, owner);
    SetLastError(0x374u);
    CHECK(pWNetPropertyDialogA(owner, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) == NO_ERROR);
    CHECK(GetLastError() == 0x374u);
    CHECK(g_hook_fired);
    CHECK(g_cap_owner_disabled);
    CHECK(pIsWindowEnabled(owner));
    CHECK(wcscmp(g_cap_title, L"Network File Properties") == 0);
    CHECK(wcsstr(g_cap_summary, L"Microsoft Windows Network") != NULL);
    CHECK(rows_contain(L"V:\\docs\\notes.txt"));
    CHECK(rows_contain(L"Local Device:\tV:"));
    CHECK(rows_contain(L"\\\\prop374srv\\alpha"));
    CHECK(rows_contain(L"Status:\tConnected"));
    CHECK(!rows_contain(L"SecretUser374"));
    CHECK(!rows_contain(L"SecretPass374"));
    CHECK(wcsstr(g_cap_summary, L"SecretUser374") == NULL);
    CHECK(wcsstr(g_cap_summary, L"SecretPass374") == NULL);

    /* 5b. Positive live deviceless UNC directory with unaligned +1 ANSI path. */
    BYTE unaligned_unc[1 + sizeof(path_unc) + 1];
    memset(unaligned_unc, 0x5A, sizeof(unaligned_unc));
    memcpy(unaligned_unc + 1, path_unc, sizeof(path_unc));
    arm_hook(ACT_CLICK_OK, NULL);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_DIR, (LPSTR)(unaligned_unc + 1),
                               TEST_WNTYPE_FILE) == NO_ERROR);
    CHECK(g_hook_fired);
    CHECK(wcscmp(g_cap_title, L"Network Directory Properties") == 0);
    CHECK(rows_contain(L"Local Device:\t(None)"));
    CHECK(rows_contain(L"\\\\prop374srv\\deviceless"));

    /* 5c. Positive multi-selection (button 11, WNPS_MULT) + IDOK. */
    arm_hook(ACT_CLICK_OK, NULL);
    CHECK(pWNetPropertyDialogA(NULL, 11u, TEST_WNPS_MULT, path_mult, TEST_WNTYPE_FILE) == NO_ERROR);
    CHECK(g_hook_fired);
    CHECK(wcscmp(g_cap_title, L"Network Selection Properties") == 0);
    CHECK(rows_contain(L"2 network item(s)"));
    CHECK(rows_contain(L"V:\\docs\\my doc.txt"));
    CHECK(rows_contain(L"\\\\prop374srv\\deviceless\\c.txt"));

    /* 5d. Genuine cancellation via IDCANCEL and WM_CLOSE. */
    arm_hook(ACT_CLICK_CANCEL, owner);
    CHECK(pWNetPropertyDialogA(owner, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_CANCELLED);
    CHECK(GetLastError() == ERROR_CANCELLED);
    CHECK(g_hook_fired && pIsWindowEnabled(owner));

    arm_hook(ACT_SEND_CLOSE, owner);
    CHECK(pWNetPropertyDialogA(owner, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_CANCELLED);
    CHECK(GetLastError() == ERROR_CANCELLED);
    CHECK(g_hook_fired && pIsWindowEnabled(owner));

    /* 5e. Same-thread reentrant call fails with ERROR_BUSY while outer completes. */
    arm_hook(ACT_REENTRANT, NULL);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) == NO_ERROR);
    CHECK(g_cap_reentrant_rc == G_ERROR_BUSY);

    /* 5f. Owner destroyed during callback -> ERROR_INVALID_HANDLE. */
    HWND doomed_owner = make_owner_window();
    CHECK(doomed_owner != NULL);
    arm_hook(ACT_DESTROY_OWNER_OK, doomed_owner);
    CHECK(pWNetPropertyDialogA(doomed_owner, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_INVALID_HANDLE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    /* 5g. Drive disconnected (remembered kept) during callback -> ERROR_CONNECTION_UNAVAIL. */
    arm_hook(ACT_DISCONNECT_DRIVE_OK, NULL);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_CONNECTION_UNAVAIL);
    CHECK(GetLastError() == ERROR_CONNECTION_UNAVAIL);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_CONNECTION_UNAVAIL);
    CHECK(pWNetRestoreConnectionW(NULL, drv_v) == NO_ERROR);

    /* 5h. Drive unmapped or remapped during callback -> ERROR_NOT_CONNECTED. */
    arm_hook(ACT_UNMAP_DRIVE_OK, NULL);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_NOT_CONNECTED);
    CHECK(GetLastError() == ERROR_NOT_CONNECTED);

    CHECK(map_conn(drv_v, share_a, RESOURCETYPE_DISK, CONNECT_UPDATE_PROFILE, NULL, NULL));
    arm_hook(ACT_REMAP_SAME_OK, NULL);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_NOT_CONNECTED);
    arm_hook(ACT_REMAP_DRIVE_OK, NULL);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_NOT_CONNECTED);
    CHECK(GetLastError() == ERROR_NOT_CONNECTED);

    /* 5i. Dialog hardening: listbox tamper, SW_HIDE + IDOK spoof, init cancel, forged EndDialog. */
    arm_hook(ACT_REPLACE_LIST_INIT, NULL);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          G_ERROR_INVALID_DATA);

    arm_hook(ACT_REPLACE_LIST_OK, NULL);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          G_ERROR_INVALID_DATA);

    arm_hook(ACT_HIDE_OK_SPOOF, NULL);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_CANCELLED);

    arm_hook(ACT_CANCEL_IN_INIT, NULL);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          ERROR_CANCELLED);

    arm_hook(ACT_FORGE_ENDDIALOG_OK, NULL);
    CHECK(pWNetPropertyDialogA(NULL, 1u, TEST_WNPS_FILE, path_v, TEST_WNTYPE_FILE) ==
          G_ERROR_INVALID_DATA);

    /* 6. Clean up all local resources and connections. */
    g_hook_armed = FALSE;
    CHECK(pUnhookWindowsHookEx(hook));
    CHECK(pDestroyWindow(owner));
    CHECK(pWNetCancelConnection2W(drv_v, CONNECT_UPDATE_PROFILE, TRUE) == NO_ERROR);
    CHECK(pWNetCancelConnection2W(share_unc, 0u, TRUE) == NO_ERROR);
    CHECK(pWNetCancelConnection2W(drv_lpt, 0u, TRUE) == NO_ERROR);
    CHECK(FreeLibrary(mpr));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_property374");
    return 0;
}
