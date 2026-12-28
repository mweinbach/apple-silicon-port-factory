/* Dynamic Win64 guest test for:
 *   - mpr.dll!WNetConnectionDialog + ordinal #8 (x64 tailjmp on Win10/Win11)
 *   - mpr.dll!WNetDisconnectDialog + ordinal #9 (x64 tailjmp on Win10/Win11)
 *   - mpr.dll!WNetConnectionDialog1W (32-byte CONNECTDLGSTRUCTW, RO_PATH=1 / USE_MRU=4)
 *   - shell32.dll!SHNetConnectionDialog (named + ordinal #160)
 *
 * Strictly guest-local disk drive mappings only (zero physical changes,
 * zero host network I/O, zero credentials). Drives genuine modal Win32 dialogs
 * via a WH_CALLWNDPROC guest hook (non-blocking if any expected control is
 * missing or an unexpected nested modal opens).
 */
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <winnetwk.h>

#define PAGE_STRIDE                             0x4000u
#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define G_CONNDLG_RO_PATH                       0x00000001u
#define G_CONNDLG_CONN_POINT                    0x00000002u
#define G_CONNDLG_USE_MRU                       0x00000004u
#define G_CONNDLG_HIDE_BOX                      0x00000008u
#define G_CONNDLG_PERSIST                       0x00000010u
#define G_CONNDLG_NOT_PERSIST                   0x00000020u

#define G_WNET_CANCEL                           0xFFFFFFFFu

#define G_ERROR_BUSY                            170u
#define G_ERROR_INVALID_WINDOW_HANDLE           1400u
#define G_ERROR_WINDOW_OF_OTHER_THREAD          1408u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION 1459u

#define G_WH_CALLWNDPROC                        4
#define G_GWL_STYLE                             (-16)
#define G_ES_READONLY                           0x0800u

#define G_WM_CLOSE                              0x0010u
#define G_WM_SHOWWINDOW                         0x0018u
#define G_WM_CHAR                               0x0102u
#define G_BM_CLICK                              0x00F5u

#define G_LB_SETCURSEL                          0x0186u
#define G_LB_GETCURSEL                          0x0188u
#define G_LB_GETTEXT                            0x0189u
#define G_LB_GETTEXTLEN                         0x018Au
#define G_LB_GETCOUNT                           0x018Bu

#define G_IDC_DRIVE_LIST                        0x0401
#define G_IDC_REMOTE_EDIT                       0x0402

#define MAX_CAP_ROWS                            32

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

typedef struct {
    DWORD         cbStructure;
    DWORD         _pad0;
    HWND          hwndOwner;
    LPNETRESOURCEW lpConnRes;
    DWORD         dwFlags;
    DWORD         dwDevNum;
} G_CONNECTDLGSTRUCTW;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT Win64 size");
_Static_assert(sizeof(G_CONNECTDLGSTRUCTW) == 32, "CONNECTDLGSTRUCTW Win64 size");
_Static_assert(offsetof(G_CONNECTDLGSTRUCTW, cbStructure) == 0, "cbStructure offset");
_Static_assert(offsetof(G_CONNECTDLGSTRUCTW, hwndOwner) == 8, "hwndOwner offset");
_Static_assert(offsetof(G_CONNECTDLGSTRUCTW, lpConnRes) == 16, "lpConnRes offset");
_Static_assert(offsetof(G_CONNECTDLGSTRUCTW, dwFlags) == 24, "dwFlags offset");
_Static_assert(offsetof(G_CONNECTDLGSTRUCTW, dwDevNum) == 28, "dwDevNum offset");
_Static_assert(sizeof(NETRESOURCEW) == 48, "NETRESOURCEW Win64 size");

typedef DWORD (WINAPI *fn_WNetConnectionDialog)(HWND, DWORD);
typedef DWORD (WINAPI *fn_WNetDisconnectDialog)(HWND, DWORD);
typedef DWORD (WINAPI *fn_WNetConnectionDialog1W)(G_CONNECTDLGSTRUCTW *);
typedef DWORD (WINAPI *fn_SHNetConnectionDialog)(HWND, LPCWSTR, DWORD);
typedef DWORD (WINAPI *fn_WNetGetConnectionW)(LPCWSTR, LPWSTR, LPDWORD);
typedef DWORD (WINAPI *fn_WNetAddConnection2W)(LPNETRESOURCEW, LPCWSTR, LPCWSTR, DWORD);
typedef DWORD (WINAPI *fn_WNetCancelConnection2W)(LPCWSTR, DWORD, BOOL);

typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, HOOKPROC, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef BOOL    (WINAPI *fn_SetWindowTextW)(HWND, LPCWSTR);
typedef LONG    (WINAPI *fn_GetWindowLongW)(HWND, int);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *fn_EndDialog)(HWND, INT_PTR);

static fn_WNetConnectionDialog   g_WNetConnectionDialog;
static fn_WNetConnectionDialog   g_MprOrd8;
static fn_WNetDisconnectDialog   g_WNetDisconnectDialog;
static fn_WNetDisconnectDialog   g_MprOrd9;
static fn_WNetConnectionDialog1W g_WNetConnectionDialog1W;
static fn_SHNetConnectionDialog  g_SHNetConnectionDialog;
static fn_WNetGetConnectionW     g_WNetGetConnectionW;
static fn_WNetAddConnection2W    g_WNetAddConnection2W;
static fn_WNetCancelConnection2W g_WNetCancelConnection2W;

static fn_CallNextHookEx         g_CallNextHookEx;
static fn_GetDlgItem             g_GetDlgItem;
static fn_GetWindowTextW         g_GetWindowTextW;
static fn_SetWindowTextW         g_SetWindowTextW;
static fn_GetWindowLongW         g_GetWindowLongW;
static fn_SendMessageW           g_SendMessageW;
static fn_PostMessageW           g_PostMessageW;
static fn_IsWindowEnabled        g_IsWindowEnabled;
static fn_CreateWindowExW        g_CreateWindowExW;
static fn_DestroyWindow          g_DestroyWindow;
static fn_EndDialog              g_EndDialog;

enum {
    DLG_KIND_CONNECT    = 0,
    DLG_KIND_DISCONNECT = 1
};

enum {
    PICK_DEFAULT     = 0,
    PICK_BY_DRIVE    = 1,
    PICK_NON_DEFAULT = 2
};

enum {
    DISMISS_OK     = 0,
    DISMISS_CANCEL = 1,
    DISMISS_CLOSE  = 2
};

enum {
    REENTER_NONE       = 0,
    REENTER_CONNECT    = 1,
    REENTER_DISCONNECT = 2
};

static volatile BOOL g_hook_armed            = FALSE;
static volatile BOOL g_hook_fired            = FALSE;
static volatile int  g_reentry_depth         = 0;

static int           g_hook_kind             = DLG_KIND_CONNECT;
static int           g_hook_pick             = PICK_DEFAULT;
static int           g_hook_dismiss          = DISMISS_OK;
static int           g_hook_reenter          = REENTER_NONE;
static BOOL          g_hook_test_ro_char     = FALSE;
static HWND          g_hook_owner_check      = NULL;
static WCHAR         g_hook_target_drive[4];
static WCHAR         g_hook_unc[128];

static BOOL          g_cap_has_list          = FALSE;
static BOOL          g_cap_has_edit          = FALSE;
static BOOL          g_cap_has_ok            = FALSE;
static BOOL          g_cap_has_cancel        = FALSE;
static BOOL          g_cap_missing_ctrl      = FALSE;
static BOOL          g_cap_sel_failed        = FALSE;
static BOOL          g_cap_nested_dlg_opened = FALSE;
static BOOL          g_cap_owner_disabled    = FALSE;
static BOOL          g_cap_edit_readonly     = FALSE;
static int           g_cap_count             = 0;
static int           g_cap_default_sel       = -1;
static int           g_cap_final_sel         = -1;
static WCHAR         g_cap_rows[MAX_CAP_ROWS][128];
static WCHAR         g_cap_chosen_drive[4];
static WCHAR         g_cap_edit_before[256];
static WCHAR         g_cap_edit_after[256];
static DWORD         g_cap_re_rc[4];

static WCHAR to_upper_w(WCHAR ch) {
    if (ch >= L'a' && ch <= L'z') {
        return (WCHAR)(ch - (L'a' - L'A'));
    }
    return ch;
}

static int is_ascii_alpha_w(WCHAR ch) {
    return (ch >= L'A' && ch <= L'Z') || (ch >= L'a' && ch <= L'z');
}

static int is_disk_letter_d_to_z(WCHAR ch) {
    WCHAR u = to_upper_w(ch);
    return u >= L'D' && u <= L'Z';
}

static DWORD drive_to_devnum(const WCHAR *drv) {
    if (!drv || !is_ascii_alpha_w(drv[0]) || drv[1] != L':') {
        return 0u;
    }
    return (DWORD)(to_upper_w(drv[0]) - L'A' + 1);
}

static int extract_drive_prefix(const WCHAR *row, WCHAR out[4]) {
    if (!row || row[0] == 0) {
        return 0;
    }
    if (is_ascii_alpha_w(row[0]) && row[1] == L':') {
        out[0] = to_upper_w(row[0]);
        out[1] = L':';
        out[2] = 0;
        return 1;
    }
    for (size_t i = 1; row[i] != 0 && row[i + 1] != 0; ++i) {
        WCHAR prev = row[i - 1];
        if ((prev == L' ' || prev == L'\t' || prev == L'(') &&
            is_ascii_alpha_w(row[i]) && row[i + 1] == L':') {
            out[0] = to_upper_w(row[i]);
            out[1] = L':';
            out[2] = 0;
            return 1;
        }
    }
    return 0;
}

static int drive_eq(const WCHAR *a, const WCHAR *b) {
    return a && b && a[0] != 0 && b[0] != 0 &&
           to_upper_w(a[0]) == to_upper_w(b[0]) &&
           a[1] == L':' && b[1] == L':';
}

static int find_row_by_drive(const WCHAR *target) {
    for (int i = 0; i < g_cap_count && i < MAX_CAP_ROWS; ++i) {
        WCHAR drv[4] = {0};
        if (extract_drive_prefix(g_cap_rows[i], drv) && drive_eq(drv, target)) {
            return i;
        }
    }
    return -1;
}

static int all_rows_valid_disk_d_to_z(void) {
    if (g_cap_count <= 0) {
        return 0;
    }
    int limit = g_cap_count < MAX_CAP_ROWS ? g_cap_count : MAX_CAP_ROWS;
    for (int i = 0; i < limit; ++i) {
        WCHAR drv[4] = {0};
        if (!extract_drive_prefix(g_cap_rows[i], drv) || !is_disk_letter_d_to_z(drv[0])) {
            return 0;
        }
    }
    return 1;
}

static void arm_hook(
    int kind,
    int pick,
    int dismiss,
    HWND owner_check,
    const WCHAR *target_drive,
    const WCHAR *unc_to_type,
    BOOL test_ro_char,
    int reenter
) {
    g_hook_armed            = FALSE;
    g_hook_fired            = FALSE;
    g_reentry_depth         = 0;
    g_hook_kind             = kind;
    g_hook_pick             = pick;
    g_hook_dismiss          = dismiss;
    g_hook_reenter          = reenter;
    g_hook_test_ro_char     = test_ro_char;
    g_hook_owner_check      = owner_check;
    g_hook_target_drive[0]  = 0;
    g_hook_unc[0]           = 0;
    if (target_drive != NULL) {
        wcsncpy(g_hook_target_drive, target_drive, 3);
        g_hook_target_drive[3] = 0;
    }
    if (unc_to_type != NULL) {
        wcsncpy(g_hook_unc, unc_to_type, 127);
        g_hook_unc[127] = 0;
    }

    g_cap_has_list          = FALSE;
    g_cap_has_edit          = FALSE;
    g_cap_has_ok            = FALSE;
    g_cap_has_cancel        = FALSE;
    g_cap_missing_ctrl      = FALSE;
    g_cap_sel_failed        = FALSE;
    g_cap_nested_dlg_opened = FALSE;
    g_cap_owner_disabled    = FALSE;
    g_cap_edit_readonly     = FALSE;
    g_cap_count             = 0;
    g_cap_default_sel       = -1;
    g_cap_final_sel         = -1;
    g_cap_chosen_drive[0]   = 0;
    g_cap_edit_before[0]    = 0;
    g_cap_edit_after[0]     = 0;
    memset(g_cap_rows, 0, sizeof(g_cap_rows));
    for (int i = 0; i < 4; ++i) {
        g_cap_re_rc[i] = 0xDEAD0000u;
    }
    g_hook_armed = TRUE;
}

static void dismiss_safely(HWND hdlg) {
    HWND hcancel = g_GetDlgItem(hdlg, IDCANCEL);
    if (hcancel != NULL) {
        g_PostMessageW(hcancel, G_BM_CLICK, 0u, 0);
        return;
    }
    g_PostMessageW(hdlg, G_WM_CLOSE, 0u, 0);
    if (g_GetDlgItem(hdlg, IDOK) == NULL) {
        g_EndDialog(hdlg, IDCANCEL);
    }
}

static void run_reentry_probes(void) {
    g_reentry_depth++;
    if (g_hook_reenter == REENTER_CONNECT) {
        WCHAR re_unc[] = L"\\\\server\\reenter_dlg1";
        NETRESOURCEW nr;
        memset(&nr, 0, sizeof(nr));
        nr.dwType       = RESOURCETYPE_DISK;
        nr.lpRemoteName = re_unc;

        G_CONNECTDLGSTRUCTW cds;
        memset(&cds, 0, sizeof(cds));
        cds.cbStructure = sizeof(cds);
        cds.hwndOwner   = NULL;
        cds.lpConnRes   = &nr;
        cds.dwFlags     = G_CONNDLG_RO_PATH;

        g_cap_re_rc[0] = g_WNetConnectionDialog(NULL, RESOURCETYPE_DISK);
        g_cap_re_rc[1] = g_MprOrd8(NULL, RESOURCETYPE_DISK);
        g_cap_re_rc[2] = g_WNetConnectionDialog1W(&cds);
        g_cap_re_rc[3] = g_SHNetConnectionDialog(NULL, L"\\\\server\\reenter_sh", RESOURCETYPE_DISK);
    } else if (g_hook_reenter == REENTER_DISCONNECT) {
        g_cap_re_rc[0] = g_WNetDisconnectDialog(NULL, RESOURCETYPE_DISK);
        g_cap_re_rc[1] = g_MprOrd9(NULL, RESOURCETYPE_DISK);
    }
    g_reentry_depth--;
}

static void handle_dialog_show(HWND hdlg) {
    HWND hlist   = g_GetDlgItem(hdlg, G_IDC_DRIVE_LIST);
    HWND hedit   = g_GetDlgItem(hdlg, G_IDC_REMOTE_EDIT);
    HWND hok     = g_GetDlgItem(hdlg, IDOK);
    HWND hcancel = g_GetDlgItem(hdlg, IDCANCEL);

    g_cap_has_list   = (hlist != NULL);
    g_cap_has_edit   = (hedit != NULL);
    g_cap_has_ok     = (hok != NULL);
    g_cap_has_cancel = (hcancel != NULL);

    if (g_hook_owner_check != NULL) {
        g_cap_owner_disabled = !g_IsWindowEnabled(g_hook_owner_check);
    }

    if (hlist != NULL) {
        g_cap_count = (int)g_SendMessageW(hlist, G_LB_GETCOUNT, 0u, 0);
        g_cap_default_sel = (int)g_SendMessageW(hlist, G_LB_GETCURSEL, 0u, 0);
        for (int i = 0; i < g_cap_count && i < MAX_CAP_ROWS; ++i) {
            LRESULT tlen = g_SendMessageW(hlist, G_LB_GETTEXTLEN, (WPARAM)i, 0);
            if (tlen > 0 && tlen < 127) {
                g_SendMessageW(hlist, G_LB_GETTEXT, (WPARAM)i, (LPARAM)g_cap_rows[i]);
            }
        }
    }

    if (hedit != NULL) {
        LONG estyle = g_GetWindowLongW(hedit, G_GWL_STYLE);
        g_cap_edit_readonly = ((estyle & (LONG)G_ES_READONLY) != 0);
        g_GetWindowTextW(hedit, g_cap_edit_before, 255);
    }

    /* Check required controls; never block if a control is missing. */
    BOOL required_ok = TRUE;
    if (g_hook_kind == DLG_KIND_CONNECT) {
        if (hlist == NULL || hedit == NULL) {
            required_ok = FALSE;
        }
        if (g_hook_dismiss == DISMISS_OK && hok == NULL) {
            required_ok = FALSE;
        }
    } else {
        if (hlist == NULL) {
            required_ok = FALSE;
        }
        if (g_hook_dismiss == DISMISS_OK && hok == NULL) {
            required_ok = FALSE;
        }
    }
    if (!required_ok) {
        g_cap_missing_ctrl = TRUE;
        dismiss_safely(hdlg);
        return;
    }

    if (g_hook_reenter != REENTER_NONE) {
        run_reentry_probes();
    }

    /* Select drive row when requested or needed. */
    if (g_cap_count > 0) {
        int chosen_idx = -1;
        if (g_hook_pick == PICK_DEFAULT) {
            chosen_idx = (g_cap_default_sel >= 0 && g_cap_default_sel < g_cap_count)
                ? g_cap_default_sel
                : 0;
            if (g_cap_default_sel < 0) {
                g_SendMessageW(hlist, G_LB_SETCURSEL, (WPARAM)chosen_idx, 0);
            }
        } else if (g_hook_pick == PICK_BY_DRIVE) {
            chosen_idx = find_row_by_drive(g_hook_target_drive);
            if (chosen_idx >= 0) {
                g_SendMessageW(hlist, G_LB_SETCURSEL, (WPARAM)chosen_idx, 0);
            }
        } else if (g_hook_pick == PICK_NON_DEFAULT) {
            if (g_hook_target_drive[0] != 0) {
                int cand = find_row_by_drive(g_hook_target_drive);
                if (cand >= 0 && cand != g_cap_default_sel) {
                    chosen_idx = cand;
                }
            }
            if (chosen_idx < 0) {
                for (int i = 0; i < g_cap_count && i < MAX_CAP_ROWS; ++i) {
                    if (i != g_cap_default_sel) {
                        chosen_idx = i;
                        break;
                    }
                }
            }
            if (chosen_idx < 0) {
                chosen_idx = 0;
            }
            g_SendMessageW(hlist, G_LB_SETCURSEL, (WPARAM)chosen_idx, 0);
        }

        if (chosen_idx >= 0 && chosen_idx < g_cap_count && chosen_idx < MAX_CAP_ROWS) {
            g_cap_final_sel = (int)g_SendMessageW(hlist, G_LB_GETCURSEL, 0u, 0);
            if (!extract_drive_prefix(g_cap_rows[chosen_idx], g_cap_chosen_drive)) {
                g_cap_sel_failed = TRUE;
            }
        } else {
            g_cap_sel_failed = TRUE;
        }
    } else {
        g_cap_sel_failed = TRUE;
    }

    /* Interact with remote path edit control for connect dialogs. */
    if (g_hook_kind == DLG_KIND_CONNECT && hedit != NULL) {
        if (g_hook_test_ro_char) {
            g_SendMessageW(hedit, G_WM_CHAR, (WPARAM)L'X', 0);
            g_GetWindowTextW(hedit, g_cap_edit_after, 255);
        } else if (g_hook_unc[0] != 0) {
            g_SetWindowTextW(hedit, g_hook_unc);
            g_GetWindowTextW(hedit, g_cap_edit_after, 255);
        } else {
            g_GetWindowTextW(hedit, g_cap_edit_after, 255);
        }
    }

    if (g_hook_dismiss == DISMISS_OK) {
        if (g_cap_sel_failed) {
            dismiss_safely(hdlg);
            return;
        }
        g_PostMessageW(hok, G_BM_CLICK, 0u, 0);
    } else if (g_hook_dismiss == DISMISS_CLOSE) {
        g_PostMessageW(hdlg, G_WM_CLOSE, 0u, 0);
    } else {
        dismiss_safely(hdlg);
    }
}

static LRESULT CALLBACK guest_drive_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_hook_armed) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;
        if (cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            HWND hdlg = cwp->hwnd;
            if (hdlg != NULL && hdlg != g_hook_owner_check) {
                LONG style = g_GetWindowLongW(hdlg, G_GWL_STYLE);
                if ((style & (LONG)WS_CHILD) == 0) {
                    if (g_reentry_depth > 0) {
                        g_cap_nested_dlg_opened = TRUE;
                        dismiss_safely(hdlg);
                        return g_CallNextHookEx(NULL, code, wParam, lParam);
                    }
                    if (!g_hook_fired) {
                        g_hook_fired = TRUE;
                        handle_dialog_show(hdlg);
                    }
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

static HWND make_owner_window(void) {
    return g_CreateWindowExW(
        0u, L"Static", L"Drive391 Owner", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL);
}

static int is_type_reject_rc(DWORD rc) {
    return rc == ERROR_NOT_SUPPORTED ||
           rc == ERROR_BAD_DEV_TYPE ||
           rc == ERROR_INVALID_PARAMETER;
}

static int is_owner_reject_rc(DWORD rc) {
    return rc == ERROR_INVALID_HANDLE ||
           rc == G_ERROR_INVALID_WINDOW_HANDLE ||
           rc == G_ERROR_WINDOW_OF_OTHER_THREAD;
}

static int is_ptr_or_param_reject_rc(DWORD rc) {
    return rc == ERROR_INVALID_ADDRESS || rc == ERROR_INVALID_PARAMETER;
}

static int verify_mapped(const WCHAR *drv, const WCHAR *expected_unc) {
    WCHAR remote[256];
    memset(remote, 0, sizeof(remote));
    DWORD len = 256u;
    DWORD rc = g_WNetGetConnectionW(drv, remote, &len);
    return rc == NO_ERROR && _wcsicmp(remote, expected_unc) == 0;
}

static int verify_unmapped(const WCHAR *drv) {
    WCHAR remote[256];
    DWORD len = 256u;
    DWORD rc = g_WNetGetConnectionW(drv, remote, &len);
    return rc == ERROR_NOT_CONNECTED;
}

static BOOL seed_disk_mapping(WCHAR *local, WCHAR *remote) {
    NETRESOURCEW nr;
    memset(&nr, 0, sizeof(nr));
    nr.dwType       = RESOURCETYPE_DISK;
    nr.lpLocalName  = local;
    nr.lpRemoteName = remote;
    return g_WNetAddConnection2W(&nr, NULL, NULL, 0u) == NO_ERROR;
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
    HMODULE sh32 = LoadLibraryW(L"shell32.dll");
    CHECK(k32 != NULL && u32 != NULL && mpr != NULL && sh32 != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) &&
          is_port_builtin(mpr) && is_port_builtin(sh32));

    /* Dynamic Win64 bindings: named + ordinals (#8/#9 in mpr, #160 in shell32). */
    GET(mpr, fn_WNetConnectionDialog, WNetConnectionDialog);
    GET(mpr, fn_WNetDisconnectDialog, WNetDisconnectDialog);
    GET(mpr, fn_WNetConnectionDialog1W, WNetConnectionDialog1W);
    GET(mpr, fn_WNetGetConnectionW, WNetGetConnectionW);
    GET(mpr, fn_WNetAddConnection2W, WNetAddConnection2W);
    GET(mpr, fn_WNetCancelConnection2W, WNetCancelConnection2W);

    fn_WNetConnectionDialog pMprOrd8 =
        (fn_WNetConnectionDialog)(void *)GetProcAddress(mpr, MAKEINTRESOURCEA(8));
    fn_WNetDisconnectDialog pMprOrd9 =
        (fn_WNetDisconnectDialog)(void *)GetProcAddress(mpr, MAKEINTRESOURCEA(9));
    CHECK(pMprOrd8 != NULL && pMprOrd9 != NULL);

    GET(sh32, fn_SHNetConnectionDialog, SHNetConnectionDialog);
    fn_SHNetConnectionDialog pSHNetOrd160 =
        (fn_SHNetConnectionDialog)(void *)GetProcAddress(sh32, MAKEINTRESOURCEA(160));
    CHECK(pSHNetOrd160 != NULL && pSHNetOrd160 == pSHNetConnectionDialog);

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_SetWindowTextW, SetWindowTextW);
    GET(u32, fn_GetWindowLongW, GetWindowLongW);
    GET(u32, fn_SendMessageW, SendMessageW);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_EndDialog, EndDialog);

    g_WNetConnectionDialog   = pWNetConnectionDialog;
    g_MprOrd8                = pMprOrd8;
    g_WNetDisconnectDialog   = pWNetDisconnectDialog;
    g_MprOrd9                = pMprOrd9;
    g_WNetConnectionDialog1W = pWNetConnectionDialog1W;
    g_SHNetConnectionDialog  = pSHNetConnectionDialog;
    g_WNetGetConnectionW     = pWNetGetConnectionW;
    g_WNetAddConnection2W    = pWNetAddConnection2W;
    g_WNetCancelConnection2W = pWNetCancelConnection2W;

    g_CallNextHookEx         = pCallNextHookEx;
    g_GetDlgItem             = pGetDlgItem;
    g_GetWindowTextW         = pGetWindowTextW;
    g_SetWindowTextW         = pSetWindowTextW;
    g_GetWindowLongW         = pGetWindowLongW;
    g_SendMessageW           = pSendMessageW;
    g_PostMessageW           = pPostMessageW;
    g_IsWindowEnabled        = pIsWindowEnabled;
    g_CreateWindowExW        = pCreateWindowExW;
    g_DestroyWindow          = pDestroyWindow;
    g_EndDialog              = pEndDialog;

    /* ------------------------------------------------------------------
     * 1. Pre-flight validation, 0x4000 guard-page spans, and headless
     *    refusal (1459) with no hook installed.
     * ------------------------------------------------------------------ */
    WCHAR seed_drv[] = L"Z:";
    WCHAR seed_unc[] = L"\\\\server\\headless_seed";
    CHECK(seed_disk_mapping(seed_drv, seed_unc));
    CHECK(verify_mapped(seed_drv, seed_unc));

    /* 1a. Non-disk / invalid dwType rejected across all entry points. */
    CHECK(is_type_reject_rc(pMprOrd8(NULL, RESOURCETYPE_PRINT)));
    CHECK(is_type_reject_rc(pWNetConnectionDialog(NULL, RESOURCETYPE_PRINT)));
    CHECK(is_type_reject_rc(pWNetConnectionDialog(NULL, 99u)));
    CHECK(is_type_reject_rc(pMprOrd8(NULL, 99u)));
    CHECK(is_type_reject_rc(pWNetDisconnectDialog(NULL, RESOURCETYPE_PRINT)));
    CHECK(is_type_reject_rc(pWNetDisconnectDialog(NULL, 99u)));
    CHECK(is_type_reject_rc(pMprOrd9(NULL, RESOURCETYPE_PRINT)));
    CHECK(is_type_reject_rc(pMprOrd9(NULL, 99u)));
    CHECK(is_type_reject_rc(pSHNetConnectionDialog(NULL, L"\\\\server\\share", RESOURCETYPE_PRINT)));
    CHECK(is_type_reject_rc(pSHNetOrd160(NULL, NULL, 99u)));

    WCHAR bad_prt_unc[] = L"\\\\server\\printer";
    NETRESOURCEW bad_nr;
    memset(&bad_nr, 0, sizeof(bad_nr));
    bad_nr.dwType       = RESOURCETYPE_PRINT;
    bad_nr.lpRemoteName = bad_prt_unc;
    G_CONNECTDLGSTRUCTW bad_cds;
    memset(&bad_cds, 0, sizeof(bad_cds));
    bad_cds.cbStructure = sizeof(bad_cds);
    bad_cds.lpConnRes   = &bad_nr;
    CHECK(is_type_reject_rc(pWNetConnectionDialog1W(&bad_cds)));

    /* 1b. CONNECTDLGSTRUCTW struct / flag / pointer validation. */
    CHECK(is_ptr_or_param_reject_rc(pWNetConnectionDialog1W(NULL)));

    WCHAR ok_unc[] = L"\\\\server\\share";
    NETRESOURCEW ok_nr;
    memset(&ok_nr, 0, sizeof(ok_nr));
    ok_nr.dwType       = RESOURCETYPE_DISK;
    ok_nr.lpRemoteName = ok_unc;

    G_CONNECTDLGSTRUCTW cds_bad_sz;
    memset(&cds_bad_sz, 0, sizeof(cds_bad_sz));
    cds_bad_sz.cbStructure = 24u;
    cds_bad_sz.lpConnRes   = &ok_nr;
    DWORD rc = pWNetConnectionDialog1W(&cds_bad_sz);
    CHECK(rc == ERROR_INVALID_PARAMETER || rc == ERROR_BAD_LENGTH);

    cds_bad_sz.cbStructure = 0u;
    rc = pWNetConnectionDialog1W(&cds_bad_sz);
    CHECK(rc == ERROR_INVALID_PARAMETER || rc == ERROR_BAD_LENGTH);

    G_CONNECTDLGSTRUCTW cds_null_res;
    memset(&cds_null_res, 0, sizeof(cds_null_res));
    cds_null_res.cbStructure = sizeof(cds_null_res);
    cds_null_res.lpConnRes   = NULL;
    CHECK(is_ptr_or_param_reject_rc(pWNetConnectionDialog1W(&cds_null_res)));

    /* RO_PATH requires a non-NULL remote name; PERSIST|NOT_PERSIST conflict. */
    NETRESOURCEW nr_no_remote;
    memset(&nr_no_remote, 0, sizeof(nr_no_remote));
    nr_no_remote.dwType       = RESOURCETYPE_DISK;
    nr_no_remote.lpRemoteName = NULL;
    G_CONNECTDLGSTRUCTW cds_bad_flags;
    memset(&cds_bad_flags, 0, sizeof(cds_bad_flags));
    cds_bad_flags.cbStructure = sizeof(cds_bad_flags);
    cds_bad_flags.lpConnRes   = &nr_no_remote;
    cds_bad_flags.dwFlags     = G_CONNDLG_RO_PATH;
    rc = pWNetConnectionDialog1W(&cds_bad_flags);
    CHECK(rc != NO_ERROR && rc != G_WNET_CANCEL && rc != G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    cds_bad_flags.lpConnRes = &ok_nr;
    cds_bad_flags.dwFlags   = G_CONNDLG_PERSIST | G_CONNDLG_NOT_PERSIST;
    CHECK(pWNetConnectionDialog1W(&cds_bad_flags) == ERROR_INVALID_PARAMETER);

    /* 1c. Bogus owner HWND & cross-thread owner HWND rejection. */
    HWND bogus_hwnd = (HWND)(uintptr_t)0x12345678u;
    CHECK(is_owner_reject_rc(pWNetConnectionDialog(bogus_hwnd, RESOURCETYPE_DISK)));
    CHECK(is_owner_reject_rc(pMprOrd8(bogus_hwnd, RESOURCETYPE_DISK)));
    CHECK(is_owner_reject_rc(pWNetDisconnectDialog(bogus_hwnd, RESOURCETYPE_DISK)));
    CHECK(is_owner_reject_rc(pMprOrd9(bogus_hwnd, RESOURCETYPE_DISK)));
    CHECK(is_owner_reject_rc(pSHNetConnectionDialog(bogus_hwnd, L"\\\\server\\share", RESOURCETYPE_DISK)));

    G_CONNECTDLGSTRUCTW cds_owner;
    memset(&cds_owner, 0, sizeof(cds_owner));
    cds_owner.cbStructure = sizeof(cds_owner);
    cds_owner.hwndOwner   = bogus_hwnd;
    cds_owner.lpConnRes   = &ok_nr;
    cds_owner.dwFlags     = G_CONNDLG_RO_PATH;
    CHECK(is_owner_reject_rc(pWNetConnectionDialog1W(&cds_owner)));

    CrossThreadOwnerCtx xctx;
    memset(&xctx, 0, sizeof(xctx));
    xctx.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    xctx.done_ev  = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(xctx.ready_ev != NULL && xctx.done_ev != NULL);
    HANDLE hthr = CreateThread(NULL, 0, other_thread_owner_proc, &xctx, 0, NULL);
    CHECK(hthr != NULL);
    CHECK(WaitForSingleObject(xctx.ready_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(xctx.hwnd != NULL);

    CHECK(is_owner_reject_rc(pWNetConnectionDialog(xctx.hwnd, RESOURCETYPE_DISK)));
    CHECK(is_owner_reject_rc(pMprOrd8(xctx.hwnd, RESOURCETYPE_DISK)));
    CHECK(is_owner_reject_rc(pWNetDisconnectDialog(xctx.hwnd, RESOURCETYPE_DISK)));
    CHECK(is_owner_reject_rc(pMprOrd9(xctx.hwnd, RESOURCETYPE_DISK)));
    CHECK(is_owner_reject_rc(pSHNetConnectionDialog(xctx.hwnd, L"\\\\server\\share", RESOURCETYPE_DISK)));
    cds_owner.hwndOwner = xctx.hwnd;
    CHECK(is_owner_reject_rc(pWNetConnectionDialog1W(&cds_owner)));

    SetEvent(xctx.done_ev);
    CHECK(WaitForSingleObject(hthr, 5000u) == WAIT_OBJECT_0);
    CloseHandle(hthr);
    CloseHandle(xctx.ready_ev);
    CloseHandle(xctx.done_ev);

    /* 1d. Guard-page-straddling 0x4000 spans -> ERROR_INVALID_ADDRESS. */
    BYTE *guard_mem = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_mem != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard_mem + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    /* Straddling CONNECTDLGSTRUCTW (32 bytes across 0x4000 boundary). */
    G_CONNECTDLGSTRUCTW *straddle_cds = (G_CONNECTDLGSTRUCTW *)(guard_mem + PAGE_STRIDE - 16u);
    straddle_cds->cbStructure = sizeof(G_CONNECTDLGSTRUCTW);
    straddle_cds->hwndOwner   = NULL;
    CHECK(pWNetConnectionDialog1W(straddle_cds) == ERROR_INVALID_ADDRESS);

    /* Straddling NETRESOURCEW (48 bytes across 0x4000 boundary). */
    NETRESOURCEW *straddle_nr = (NETRESOURCEW *)(guard_mem + PAGE_STRIDE - 24u);
    memset(straddle_nr, 0, 24u);
    straddle_nr->dwType = RESOURCETYPE_DISK;
    G_CONNECTDLGSTRUCTW cds_bad_nr_ptr;
    memset(&cds_bad_nr_ptr, 0, sizeof(cds_bad_nr_ptr));
    cds_bad_nr_ptr.cbStructure = sizeof(cds_bad_nr_ptr);
    cds_bad_nr_ptr.lpConnRes   = straddle_nr;
    CHECK(pWNetConnectionDialog1W(&cds_bad_nr_ptr) == ERROR_INVALID_ADDRESS);

    /* Straddling lpRemoteName (wide UNC missing NUL before PAGE_NOACCESS). */
    WCHAR *straddle_unc = (WCHAR *)(guard_mem + PAGE_STRIDE - 12u);
    memcpy(straddle_unc, L"\\\\serv", 12u);
    NETRESOURCEW nr_bad_unc;
    memset(&nr_bad_unc, 0, sizeof(nr_bad_unc));
    nr_bad_unc.dwType       = RESOURCETYPE_DISK;
    nr_bad_unc.lpRemoteName = straddle_unc;
    G_CONNECTDLGSTRUCTW cds_bad_unc;
    memset(&cds_bad_unc, 0, sizeof(cds_bad_unc));
    cds_bad_unc.cbStructure = sizeof(cds_bad_unc);
    cds_bad_unc.lpConnRes   = &nr_bad_unc;
    cds_bad_unc.dwFlags     = G_CONNDLG_RO_PATH;
    CHECK(pWNetConnectionDialog1W(&cds_bad_unc) == ERROR_INVALID_ADDRESS);
    CHECK(pSHNetConnectionDialog(NULL, straddle_unc, RESOURCETYPE_DISK) == ERROR_INVALID_ADDRESS);
    CHECK(pSHNetOrd160(NULL, straddle_unc, RESOURCETYPE_DISK) == ERROR_INVALID_ADDRESS);

    CHECK(VirtualFree(guard_mem, 0u, MEM_RELEASE));

    /* 1e. Headless refusal (1459) with no hook installed; must not mutate Z:. */
    G_CONNECTDLGSTRUCTW cds_headless;
    memset(&cds_headless, 0, sizeof(cds_headless));
    cds_headless.cbStructure = sizeof(cds_headless);
    cds_headless.lpConnRes   = &ok_nr;
    cds_headless.dwFlags     = G_CONNDLG_RO_PATH;

    G_CONNECTDLGSTRUCTW cds_headless_mru;
    memset(&cds_headless_mru, 0, sizeof(cds_headless_mru));
    cds_headless_mru.cbStructure = sizeof(cds_headless_mru);
    cds_headless_mru.lpConnRes   = &nr_no_remote;
    cds_headless_mru.dwFlags     = G_CONNDLG_USE_MRU;

    CHECK(pWNetConnectionDialog(NULL, RESOURCETYPE_DISK) == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pMprOrd8(NULL, RESOURCETYPE_DISK) == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pWNetDisconnectDialog(NULL, RESOURCETYPE_DISK) == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pMprOrd9(NULL, RESOURCETYPE_DISK) == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pWNetConnectionDialog1W(&cds_headless) == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pWNetConnectionDialog1W(&cds_headless_mru) == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pSHNetConnectionDialog(NULL, L"\\\\server\\share", RESOURCETYPE_DISK) ==
          G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pSHNetOrd160(NULL, NULL, RESOURCETYPE_DISK) == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(verify_mapped(seed_drv, seed_unc));

    /* Remove temporary headless seed so D:..Z: start clean for interactive tests. */
    typedef DWORD (WINAPI *disconnect1_fn)(void *);
    disconnect1_fn disc_w = (disconnect1_fn)(void *)GetProcAddress(mpr, "WNetDisconnectDialog1W");
    disconnect1_fn disc_a = (disconnect1_fn)(void *)GetProcAddress(mpr, "WNetDisconnectDialog1A");
    CHECK(disc_w && disc_a);
    BYTE disc[41] = {0};
    DWORD cb = 40, disc_flags = 0x41;
    WCHAR *wide_drive = seed_drv;
    memcpy(disc + 1, &cb, 4);
    memcpy(disc + 17, &wide_drive, 8);
    memcpy(disc + 33, &disc_flags, 4);
    CHECK(disc_w(NULL) == ERROR_INVALID_ADDRESS);
    CHECK(disc_w(disc + 1) == NO_ERROR);
    CHECK(verify_unmapped(seed_drv));
    CHECK(seed_disk_mapping(seed_drv, seed_unc));
    char *ansi_drive = "Z:";
    memcpy(disc + 17, &ansi_drive, 8);
    CHECK(disc_a(disc + 1) == NO_ERROR);
    CHECK(verify_unmapped(seed_drv));

    /* ------------------------------------------------------------------
     * 2. Install WH_CALLWNDPROC guest hook and drive real modal dialogs.
     * ------------------------------------------------------------------ */
    HHOOK hook = pSetWindowsHookExW(
        G_WH_CALLWNDPROC, guest_drive_hook, NULL, GetCurrentThreadId());
    CHECK(hook != NULL);

    HWND owner = make_owner_window();
    CHECK(owner != NULL);

    /* 2a. Genuine cancel (IDCANCEL & WM_CLOSE) -> 0xFFFFFFFF with zero side effects. */
    arm_hook(DLG_KIND_CONNECT, PICK_DEFAULT, DISMISS_CANCEL, owner,
             NULL, L"\\\\server\\canceled", FALSE, REENTER_NONE);
    CHECK(pWNetConnectionDialog(owner, RESOURCETYPE_DISK) == G_WNET_CANCEL);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(g_cap_has_list && g_cap_has_edit && g_cap_has_ok && g_cap_has_cancel);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(!g_cap_edit_readonly);
    CHECK(all_rows_valid_disk_d_to_z());
    CHECK(verify_unmapped(g_cap_chosen_drive));

    arm_hook(DLG_KIND_CONNECT, PICK_DEFAULT, DISMISS_CLOSE, owner,
             NULL, L"\\\\server\\closed_ord8", FALSE, REENTER_NONE);
    CHECK(pMprOrd8(owner, RESOURCETYPE_DISK) == G_WNET_CANCEL);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && pIsWindowEnabled(owner));
    CHECK(verify_unmapped(g_cap_chosen_drive));

    WCHAR cancel_ro_unc[] = L"\\\\server\\ro_cancel";
    NETRESOURCEW nr_cancel;
    memset(&nr_cancel, 0, sizeof(nr_cancel));
    nr_cancel.dwType       = RESOURCETYPE_DISK;
    nr_cancel.lpRemoteName = cancel_ro_unc;
    G_CONNECTDLGSTRUCTW cds_cancel;
    memset(&cds_cancel, 0, sizeof(cds_cancel));
    cds_cancel.cbStructure = sizeof(cds_cancel);
    cds_cancel.hwndOwner   = owner;
    cds_cancel.lpConnRes   = &nr_cancel;
    cds_cancel.dwFlags     = G_CONNDLG_RO_PATH;
    cds_cancel.dwDevNum    = 0xCAFEu;
    arm_hook(DLG_KIND_CONNECT, PICK_DEFAULT, DISMISS_CANCEL, owner,
             NULL, NULL, TRUE, REENTER_NONE);
    CHECK(pWNetConnectionDialog1W(&cds_cancel) == G_WNET_CANCEL);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && g_cap_edit_readonly);
    CHECK(_wcsicmp(g_cap_edit_before, L"\\\\server\\ro_cancel") == 0);
    CHECK(_wcsicmp(g_cap_edit_after, L"\\\\server\\ro_cancel") == 0);
    CHECK(verify_unmapped(g_cap_chosen_drive));

    arm_hook(DLG_KIND_CONNECT, PICK_DEFAULT, DISMISS_CANCEL, owner,
             NULL, NULL, TRUE, REENTER_NONE);
    CHECK(pSHNetConnectionDialog(owner, L"\\\\server\\sh_cancel", RESOURCETYPE_DISK) == G_WNET_CANCEL);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && g_cap_edit_readonly);
    CHECK(_wcsicmp(g_cap_edit_before, L"\\\\server\\sh_cancel") == 0);
    CHECK(_wcsicmp(g_cap_edit_after, L"\\\\server\\sh_cancel") == 0);

    arm_hook(DLG_KIND_CONNECT, PICK_DEFAULT, DISMISS_CLOSE, owner,
             NULL, NULL, FALSE, REENTER_NONE);
    CHECK(pSHNetOrd160(owner, NULL, RESOURCETYPE_DISK) == G_WNET_CANCEL);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_edit_readonly);

    /* 2b. Real mapping via WNetConnectionDialog (default / D: first available). */
    WCHAR drv1[4] = {0};
    arm_hook(DLG_KIND_CONNECT, PICK_DEFAULT, DISMISS_OK, owner,
             NULL, L"\\\\server\\share", FALSE, REENTER_NONE);
    CHECK(pWNetConnectionDialog(owner, RESOURCETYPE_DISK) == NO_ERROR);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(!g_cap_edit_readonly);
    CHECK(all_rows_valid_disk_d_to_z());
    CHECK(find_row_by_drive(L"D:") >= 0);
    CHECK(is_disk_letter_d_to_z(g_cap_chosen_drive[0]));
    wcscpy(drv1, g_cap_chosen_drive);
    CHECK(verify_mapped(drv1, L"\\\\server\\share"));

    /* 2c. Real mapping via MPR #8 with explicit listbox control selection. */
    WCHAR drv2[4] = {0};
    const WCHAR *prefer_ord8 = drive_eq(drv1, L"D:") ? L"M:" : L"D:";
    arm_hook(DLG_KIND_CONNECT, PICK_NON_DEFAULT, DISMISS_OK, owner,
             prefer_ord8, L"\\\\server\\share_ord8", FALSE, REENTER_NONE);
    CHECK(pMprOrd8(owner, RESOURCETYPE_DISK) == NO_ERROR);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(g_cap_final_sel >= 0 && (g_cap_count <= 1 || g_cap_final_sel != g_cap_default_sel));
    CHECK(find_row_by_drive(drv1) < 0); /* drv1 already mapped, must not be offered */
    CHECK(!drive_eq(g_cap_chosen_drive, drv1));
    wcscpy(drv2, g_cap_chosen_drive);
    CHECK(verify_mapped(drv2, L"\\\\server\\share_ord8"));
    CHECK(verify_mapped(drv1, L"\\\\server\\share"));

    /* 2d. Real mapping via WNetConnectionDialog1W (editable prefill + dwDevNum). */
    WCHAR drv3[4] = {0};
    WCHAR prefill_unc[] = L"\\\\server\\prefill";
    NETRESOURCEW nr_edit;
    memset(&nr_edit, 0, sizeof(nr_edit));
    nr_edit.dwType       = RESOURCETYPE_DISK;
    nr_edit.lpRemoteName = prefill_unc;
    G_CONNECTDLGSTRUCTW cds_edit;
    memset(&cds_edit, 0, sizeof(cds_edit));
    cds_edit.cbStructure = sizeof(cds_edit);
    cds_edit.hwndOwner   = owner;
    cds_edit.lpConnRes   = &nr_edit;
    cds_edit.dwFlags     = 0u;
    cds_edit.dwDevNum    = 0u;

    arm_hook(DLG_KIND_CONNECT, PICK_NON_DEFAULT, DISMISS_OK, owner,
             L"K:", L"\\\\server\\share_dlg1", FALSE, REENTER_NONE);
    CHECK(pWNetConnectionDialog1W(&cds_edit) == NO_ERROR);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(g_cap_final_sel >= 0 && (g_cap_count <= 1 || g_cap_final_sel != g_cap_default_sel));
    CHECK(!g_cap_edit_readonly);
    CHECK(_wcsicmp(g_cap_edit_before, L"\\\\server\\prefill") == 0);
    CHECK(_wcsicmp(g_cap_edit_after, L"\\\\server\\share_dlg1") == 0);
    wcscpy(drv3, g_cap_chosen_drive);
    CHECK(cds_edit.dwDevNum == drive_to_devnum(drv3));
    CHECK(verify_mapped(drv3, L"\\\\server\\share_dlg1"));

    /* 2e. Real mapping via WNetConnectionDialog1W with CONNDLG_RO_PATH = 1. */
    WCHAR drv4[4] = {0};
    WCHAR ro_unc[] = L"\\\\server\\share_ro";
    NETRESOURCEW nr_ro;
    memset(&nr_ro, 0, sizeof(nr_ro));
    nr_ro.dwType       = RESOURCETYPE_DISK;
    nr_ro.lpRemoteName = ro_unc;
    G_CONNECTDLGSTRUCTW cds_ro;
    memset(&cds_ro, 0, sizeof(cds_ro));
    cds_ro.cbStructure = sizeof(cds_ro);
    cds_ro.hwndOwner   = owner;
    cds_ro.lpConnRes   = &nr_ro;
    cds_ro.dwFlags     = G_CONNDLG_RO_PATH;
    cds_ro.dwDevNum    = 0u;

    arm_hook(DLG_KIND_CONNECT, PICK_DEFAULT, DISMISS_OK, owner,
             NULL, NULL, TRUE, REENTER_NONE);
    CHECK(pWNetConnectionDialog1W(&cds_ro) == NO_ERROR);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(g_cap_edit_readonly);
    CHECK(_wcsicmp(g_cap_edit_before, L"\\\\server\\share_ro") == 0);
    CHECK(_wcsicmp(g_cap_edit_after, L"\\\\server\\share_ro") == 0);
    wcscpy(drv4, g_cap_chosen_drive);
    CHECK(cds_ro.dwDevNum == drive_to_devnum(drv4));
    CHECK(verify_mapped(drv4, L"\\\\server\\share_ro"));

    /* 2f. Real mapping via shell32!SHNetConnectionDialog (RO_PATH=1 & USE_MRU=4). */
    WCHAR drv5[4] = {0};
    arm_hook(DLG_KIND_CONNECT, PICK_NON_DEFAULT, DISMISS_OK, owner,
             L"R:", NULL, TRUE, REENTER_NONE);
    CHECK(pSHNetConnectionDialog(owner, L"\\\\server\\sh_ro", RESOURCETYPE_DISK) == NO_ERROR);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(g_cap_edit_readonly);
    CHECK(_wcsicmp(g_cap_edit_before, L"\\\\server\\sh_ro") == 0);
    CHECK(_wcsicmp(g_cap_edit_after, L"\\\\server\\sh_ro") == 0);
    wcscpy(drv5, g_cap_chosen_drive);
    CHECK(verify_mapped(drv5, L"\\\\server\\sh_ro"));

    WCHAR drv6[4] = {0};
    arm_hook(DLG_KIND_CONNECT, PICK_DEFAULT, DISMISS_OK, owner,
             NULL, L"\\\\server\\sh_mru", FALSE, REENTER_NONE);
    CHECK(pSHNetOrd160(owner, NULL, RESOURCETYPE_DISK) == NO_ERROR);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(!g_cap_edit_readonly);
    wcscpy(drv6, g_cap_chosen_drive);
    CHECK(verify_mapped(drv6, L"\\\\server\\sh_mru"));

    /* ------------------------------------------------------------------
     * 3. Real disconnect via WNetDisconnectDialog and MPR #9 without any
     *    hardcoded selected drive.
     * ------------------------------------------------------------------ */
    /* 3a. Genuine cancel on WNetDisconnectDialog & #9 leaves all drives mapped. */
    arm_hook(DLG_KIND_DISCONNECT, PICK_DEFAULT, DISMISS_CANCEL, owner,
             NULL, NULL, FALSE, REENTER_NONE);
    CHECK(pWNetDisconnectDialog(owner, RESOURCETYPE_DISK) == G_WNET_CANCEL);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && g_cap_has_list);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(g_cap_count >= 6);
    CHECK(find_row_by_drive(drv1) >= 0 && find_row_by_drive(drv2) >= 0 &&
          find_row_by_drive(drv3) >= 0 && find_row_by_drive(drv4) >= 0 &&
          find_row_by_drive(drv5) >= 0 && find_row_by_drive(drv6) >= 0);

    arm_hook(DLG_KIND_DISCONNECT, PICK_DEFAULT, DISMISS_CLOSE, owner,
             NULL, NULL, FALSE, REENTER_NONE);
    CHECK(pMprOrd9(owner, RESOURCETYPE_DISK) == G_WNET_CANCEL);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && pIsWindowEnabled(owner));
    CHECK(verify_mapped(drv1, L"\\\\server\\share"));
    CHECK(verify_mapped(drv2, L"\\\\server\\share_ord8"));
    CHECK(verify_mapped(drv3, L"\\\\server\\share_dlg1"));
    CHECK(verify_mapped(drv4, L"\\\\server\\share_ro"));
    CHECK(verify_mapped(drv5, L"\\\\server\\sh_ro"));
    CHECK(verify_mapped(drv6, L"\\\\server\\sh_mru"));

    /* 3b. WNetDisconnectDialog with dynamic listbox selection of drv3. */
    arm_hook(DLG_KIND_DISCONNECT, PICK_BY_DRIVE, DISMISS_OK, owner,
             drv3, NULL, FALSE, REENTER_NONE);
    CHECK(pWNetDisconnectDialog(owner, RESOURCETYPE_DISK) == NO_ERROR);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(drive_eq(g_cap_chosen_drive, drv3));
    CHECK(verify_unmapped(drv3));
    CHECK(verify_mapped(drv1, L"\\\\server\\share"));
    CHECK(verify_mapped(drv2, L"\\\\server\\share_ord8"));
    CHECK(verify_mapped(drv4, L"\\\\server\\share_ro"));
    CHECK(verify_mapped(drv5, L"\\\\server\\sh_ro"));
    CHECK(verify_mapped(drv6, L"\\\\server\\sh_mru"));

    /* 3c. MPR #9 disconnecting whatever drive the dialog selected by default. */
    WCHAR disc_default[4] = {0};
    arm_hook(DLG_KIND_DISCONNECT, PICK_DEFAULT, DISMISS_OK, owner,
             NULL, NULL, FALSE, REENTER_NONE);
    CHECK(pMprOrd9(owner, RESOURCETYPE_DISK) == NO_ERROR);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(find_row_by_drive(drv3) < 0); /* drv3 already disconnected */
    wcscpy(disc_default, g_cap_chosen_drive);
    CHECK(drive_eq(disc_default, drv1) || drive_eq(disc_default, drv2) ||
          drive_eq(disc_default, drv4) || drive_eq(disc_default, drv5) ||
          drive_eq(disc_default, drv6));
    CHECK(verify_unmapped(disc_default));

    /* 3d. MPR #9 with dynamic selection of another still-connected drive. */
    const WCHAR *disc_second = drive_eq(disc_default, drv5) ? drv4 : drv5;
    arm_hook(DLG_KIND_DISCONNECT, PICK_BY_DRIVE, DISMISS_OK, owner,
             disc_second, NULL, FALSE, REENTER_NONE);
    CHECK(pMprOrd9(owner, RESOURCETYPE_DISK) == NO_ERROR);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(find_row_by_drive(disc_default) < 0);
    CHECK(drive_eq(g_cap_chosen_drive, disc_second));
    CHECK(verify_unmapped(disc_second));

    /* 3e. Freed drive drv3 reappears in connect listbox and can be remapped. */
    arm_hook(DLG_KIND_CONNECT, PICK_BY_DRIVE, DISMISS_OK, owner,
             drv3, L"\\\\server\\reconnected", FALSE, REENTER_NONE);
    CHECK(pWNetConnectionDialog(owner, RESOURCETYPE_DISK) == NO_ERROR);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(drive_eq(g_cap_chosen_drive, drv3));
    CHECK(verify_mapped(drv3, L"\\\\server\\reconnected"));

    /* ------------------------------------------------------------------
     * 4. Hook-driven modal reentry: nested calls fail with ERROR_BUSY
     *    while the outer modal completes cleanly.
     * ------------------------------------------------------------------ */
    WCHAR drv_re[4] = {0};
    arm_hook(DLG_KIND_CONNECT, PICK_DEFAULT, DISMISS_OK, owner,
             NULL, NULL, TRUE, REENTER_CONNECT);
    CHECK(pSHNetConnectionDialog(owner, L"\\\\server\\outer_reenter", RESOURCETYPE_DISK) == NO_ERROR);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(!g_cap_nested_dlg_opened);
    CHECK(g_cap_re_rc[0] == G_ERROR_BUSY);
    CHECK(g_cap_re_rc[1] == G_ERROR_BUSY);
    CHECK(g_cap_re_rc[2] == G_ERROR_BUSY);
    CHECK(g_cap_re_rc[3] == G_ERROR_BUSY);
    wcscpy(drv_re, g_cap_chosen_drive);
    CHECK(verify_mapped(drv_re, L"\\\\server\\outer_reenter"));

    arm_hook(DLG_KIND_DISCONNECT, PICK_BY_DRIVE, DISMISS_OK, owner,
             drv_re, NULL, FALSE, REENTER_DISCONNECT);
    CHECK(pMprOrd9(owner, RESOURCETYPE_DISK) == NO_ERROR);
    CHECK(g_hook_fired && !g_cap_missing_ctrl && !g_cap_sel_failed);
    CHECK(!g_cap_nested_dlg_opened);
    CHECK(g_cap_re_rc[0] == G_ERROR_BUSY);
    CHECK(g_cap_re_rc[1] == G_ERROR_BUSY);
    CHECK(verify_unmapped(drv_re));

    /* ------------------------------------------------------------------
     * 5. Clean up all local guest mappings, hooks, windows, and DLLs.
     * ------------------------------------------------------------------ */
    g_hook_armed = FALSE;
    CHECK(pUnhookWindowsHookEx(hook));
    CHECK(pDestroyWindow(owner));

    const WCHAR *all_drives[6] = { drv1, drv2, drv3, drv4, drv5, drv6 };
    for (int i = 0; i < 6; ++i) {
        if (all_drives[i][0] != 0 && !verify_unmapped(all_drives[i])) {
            CHECK(pWNetCancelConnection2W(all_drives[i], CONNECT_UPDATE_PROFILE, TRUE) == NO_ERROR);
            CHECK(verify_unmapped(all_drives[i]));
        }
    }

    CHECK(FreeLibrary(sh32));
    CHECK(FreeLibrary(mpr));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_drive391");
    return 0;
}
