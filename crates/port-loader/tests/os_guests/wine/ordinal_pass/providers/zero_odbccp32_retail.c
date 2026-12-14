// Dynamic Win64 guest test for verified guest-local odbccp32.dll retail exports:
//   SelectTransDlg             (#112, RVA 0xa880)
//   SQLLoadDriverListBox       (#231, RVA 0x129d0)
//   SQLLoadDataSourcesListBox  (#232, RVA 0xa150)
// Exercises positive/negative paths, exact ordinal bindings, unaligned guest
// structs/pointers, real user32 dialog/ListBox dispatch, guest ConfigTranslator
// DLL callback invocation, ListView driver/DSN population, selection restore,
// config-mode handling, and withheld #30 stub presence.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

/* ODBC Installer constants */
#define LOCAL_ODBC_BOTH_DSN           0u
#define LOCAL_ODBC_USER_DSN           1u
#define LOCAL_ODBC_SYSTEM_DSN         2u
#define LOCAL_ODBC_INSTALL_COMPLETE   2u
#define LOCAL_ODBC_ERROR_USER_CANCELED 16u
#define LOCAL_SQL_SUCCESS_WITH_INFO   1

/* SelectTransDlg control IDs & messages (retail 0x18000a880) */
#define LOCAL_IDC_TRANS_LIST          0x0463u
#define LOCAL_IDHELP_ODBC             0x040eu

/* ListView messages & flags (retail 0x1800129d0, 0x18000a150) */
#define LOCAL_LVM_GETITEMCOUNT        0x1004u
#define LOCAL_LVM_DELETEALLITEMS      0x1009u
#define LOCAL_LVM_GETNEXTITEM         0x100cu
#define LOCAL_LVM_SETCOLUMNWIDTH      0x101eu
#define LOCAL_LVM_GETITEMW            0x104bu
#define LOCAL_LVM_SETITEMW            0x104cu
#define LOCAL_LVM_INSERTITEMW         0x104du
#define LOCAL_LVM_FINDITEMW           0x1053u
#define LOCAL_LVM_INSERTCOLUMNW       0x1061u
#define LOCAL_LVM_GETITEMTEXTW        0x1073u
#define LOCAL_LVM_SETITEMTEXTW        0x1074u

#define LOCAL_LVSCW_AUTOSIZE_USEHEADER ((LPARAM)0xfffe)
#define LOCAL_LVIF_TEXT               0x0001u
#define LOCAL_LVIF_PARAM              0x0004u
#define LOCAL_LVIF_STATE              0x0008u
#define LOCAL_LVIS_SELECTED           0x0002u
#define LOCAL_LVNI_SELECTED           0x0002u
#define LOCAL_LVFI_STRING             0x0002u
#define LOCAL_LVS_TYPEMASK            0x0003u
#define LOCAL_LVS_REPORT              0x0001u
#define LOCAL_DRIVER_STYLE_BITS       0x0019u

/* Verified 56-byte SelectTransDlg lParam block (retail 0x18000def8..0x18000e008) */
typedef struct _LOCAL_SELECT_TRANS_PARAMS {
    LPWSTR lpszName;
    WORD   cbNameMax;
    WORD   _pad0[3];
    WORD  *pcbNameOut;
    LPWSTR lpszPath;
    WORD   cbPathMax;
    WORD   _pad1[3];
    WORD  *pcbPathOut;
    DWORD *pvOption;
} LOCAL_SELECT_TRANS_PARAMS;

_Static_assert(sizeof(LOCAL_SELECT_TRANS_PARAMS) == 0x38, "SelectTransParams size");
_Static_assert(offsetof(LOCAL_SELECT_TRANS_PARAMS, lpszName) == 0x00, "lpszName offset");
_Static_assert(offsetof(LOCAL_SELECT_TRANS_PARAMS, cbNameMax) == 0x08, "cbNameMax offset");
_Static_assert(offsetof(LOCAL_SELECT_TRANS_PARAMS, pcbNameOut) == 0x10, "pcbNameOut offset");
_Static_assert(offsetof(LOCAL_SELECT_TRANS_PARAMS, lpszPath) == 0x18, "lpszPath offset");
_Static_assert(offsetof(LOCAL_SELECT_TRANS_PARAMS, cbPathMax) == 0x20, "cbPathMax offset");
_Static_assert(offsetof(LOCAL_SELECT_TRANS_PARAMS, pcbPathOut) == 0x28, "pcbPathOut offset");
_Static_assert(offsetof(LOCAL_SELECT_TRANS_PARAMS, pvOption) == 0x30, "pvOption offset");

/* Win64 LVCOLUMNW (56 bytes) */
typedef struct _LOCAL_LVCOLUMNW {
    UINT   mask;
    int    fmt;
    int    cx;
    UINT   _pad0;
    LPWSTR pszText;
    int    cchTextMax;
    int    iSubItem;
    int    iImage;
    int    iOrder;
    int    cxMin;
    int    cxDefault;
    int    cxIdeal;
    UINT   _pad1;
} LOCAL_LVCOLUMNW;

_Static_assert(sizeof(LOCAL_LVCOLUMNW) == 0x38, "LVCOLUMNW size");
_Static_assert(offsetof(LOCAL_LVCOLUMNW, pszText) == 0x10, "LVCOLUMNW pszText");
_Static_assert(offsetof(LOCAL_LVCOLUMNW, iSubItem) == 0x1c, "LVCOLUMNW iSubItem");

/* Win64 LVITEMW (88 bytes) */
typedef struct _LOCAL_LVITEMW {
    UINT   mask;
    int    iItem;
    int    iSubItem;
    UINT   state;
    UINT   stateMask;
    UINT   _pad0;
    LPWSTR pszText;
    int    cchTextMax;
    int    iImage;
    LPARAM lParam;
    int    iIndent;
    int    iGroupId;
    UINT   cColumns;
    UINT   _pad1;
    UINT  *puColumns;
    int   *piColFmt;
    int    iGroup;
    UINT   _pad2;
} LOCAL_LVITEMW;

_Static_assert(sizeof(LOCAL_LVITEMW) == 0x58, "LVITEMW size");
_Static_assert(offsetof(LOCAL_LVITEMW, pszText) == 0x18, "LVITEMW pszText");
_Static_assert(offsetof(LOCAL_LVITEMW, lParam) == 0x28, "LVITEMW lParam");

/* Win64 LVFINDINFOW (40 bytes) */
typedef struct _LOCAL_LVFINDINFOW {
    UINT    flags;
    UINT    _pad0;
    LPCWSTR psz;
    LPARAM  lParam;
    POINT   pt;
    UINT    vkDirection;
    UINT    _pad1;
} LOCAL_LVFINDINFOW;

_Static_assert(sizeof(LOCAL_LVFINDINFOW) == 0x28, "LVFINDINFOW size");
_Static_assert(offsetof(LOCAL_LVFINDINFOW, psz) == 0x08, "LVFINDINFOW psz");

/* Function pointer types */
typedef INT_PTR (WINAPI *fn_SelectTransDlg)(HWND, UINT, WPARAM, LPARAM);
typedef VOID    (WINAPI *fn_SQLLoadDriverListBox)(HWND);
typedef VOID    (WINAPI *fn_SQLLoadDataSourcesListBox)(HWND);
typedef BOOL    (WINAPI *fn_SQLWritePrivateProfileStringW)(LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR);
typedef BOOL    (WINAPI *fn_SQLInstallDriverExW)(LPCWSTR, LPCWSTR, LPWSTR, WORD, WORD *, WORD, DWORD *);
typedef BOOL    (WINAPI *fn_SQLWriteDSNToIniW)(LPCWSTR, LPCWSTR);
typedef BOOL    (WINAPI *fn_SQLRemoveDSNFromIniW)(LPCWSTR);
typedef BOOL    (WINAPI *fn_SQLSetConfigMode)(WORD);
typedef short   (WINAPI *fn_SQLInstallerErrorW)(WORD, DWORD *, LPWSTR, WORD, WORD *);

typedef ATOM     (WINAPI *fn_RegisterClassW)(const WNDCLASSW *);
typedef BOOL     (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT  (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT  (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL     (WINAPI *fn_PeekMessageA)(LPMSG, HWND, UINT, UINT, UINT);
typedef HWND     (WINAPI *fn_CreateDialogIndirectParamW)(HINSTANCE, LPCDLGTEMPLATEW, HWND, DLGPROC, LPARAM);
typedef HWND     (WINAPI *fn_GetDlgItem)(HWND, int);
typedef LONG_PTR (WINAPI *fn_GetWindowLongPtrW)(HWND, int);
typedef HWND     (WINAPI *fn_GetFocus)(void);
typedef BOOL     (WINAPI *fn_IsWindowEnabled)(HWND);
typedef BOOL     (WINAPI *fn_IsWindowVisible)(HWND);

/* Global state for ConfigTranslator export callback */
static int   g_trans_calls = 0;
static BOOL  g_trans_accept = TRUE;
static HWND  g_trans_seen_hwnd = NULL;
static DWORD g_trans_seen_in_opt = 0;
static DWORD g_trans_next_out_opt = 0x55667788u;

__declspec(dllexport) BOOL WINAPI ConfigTranslator(HWND hwndParent, DWORD *pvOption) {
    g_trans_calls++;
    g_trans_seen_hwnd = hwndParent;
    if (!pvOption) {
        return FALSE;
    }
    g_trans_seen_in_opt = *pvOption;
    if (!g_trans_accept) {
        return FALSE;
    }
    *pvOption = g_trans_next_out_opt;
    return TRUE;
}

/* Mock ListView state for guest WNDPROC */
#define MAX_LV_COLS 8
#define MAX_LV_ROWS 16

typedef struct _MOCK_LV_ROW {
    WCHAR  sub[5][128];
    LPARAM lParam;
} MOCK_LV_ROW;

static fn_DefWindowProcW g_pDefWindowProcW = NULL;
static BOOL        g_lv_fail_col = FALSE;
static int         g_lv_col_count = 0;
static WCHAR       g_lv_col_titles[MAX_LV_COLS][64];
static int         g_lv_col_cx[MAX_LV_COLS];
static int         g_lv_width_calls = 0;
static LPARAM      g_lv_last_width = 0;
static int         g_lv_delete_all_calls = 0;
static int         g_lv_row_count = 0;
static MOCK_LV_ROW g_lv_rows[MAX_LV_ROWS];
static int         g_lv_selected = -1;

static void mock_lv_reset(void) {
    g_lv_fail_col = FALSE;
    g_lv_col_count = 0;
    memset(g_lv_col_titles, 0, sizeof(g_lv_col_titles));
    memset(g_lv_col_cx, 0, sizeof(g_lv_col_cx));
    g_lv_width_calls = 0;
    g_lv_last_width = 0;
    g_lv_delete_all_calls = 0;
    g_lv_row_count = 0;
    memset(g_lv_rows, 0, sizeof(g_lv_rows));
    g_lv_selected = -1;
}

static void copy_wstr_bounded(WCHAR *dst, size_t cap, LPCWSTR src) {
    if (!dst || cap == 0) return;
    if (!src) {
        dst[0] = 0;
        return;
    }
    size_t i = 0;
    while (i + 1 < cap && src[i] != 0) {
        dst[i] = src[i];
        i++;
    }
    dst[i] = 0;
}

static int find_lv_row(LPCWSTR name) {
    for (int i = 0; i < g_lv_row_count; ++i) {
        if (_wcsicmp(g_lv_rows[i].sub[0], name) == 0) {
            return i;
        }
    }
    return -1;
}

static LRESULT CALLBACK mock_lv_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    switch (msg) {
        case LOCAL_LVM_INSERTCOLUMNW: {
            if (g_lv_fail_col || g_lv_col_count >= MAX_LV_COLS) {
                return -1;
            }
            const LOCAL_LVCOLUMNW *lvc = (const LOCAL_LVCOLUMNW *)(uintptr_t)lp;
            int idx = g_lv_col_count++;
            copy_wstr_bounded(g_lv_col_titles[idx], 64, lvc->pszText);
            g_lv_col_cx[idx] = lvc->cx;
            return idx;
        }
        case LOCAL_LVM_SETCOLUMNWIDTH: {
            g_lv_width_calls++;
            g_lv_last_width = lp;
            return 1;
        }
        case LOCAL_LVM_DELETEALLITEMS: {
            g_lv_delete_all_calls++;
            g_lv_row_count = 0;
            g_lv_selected = -1;
            return 1;
        }
        case LOCAL_LVM_GETITEMCOUNT: {
            return g_lv_row_count;
        }
        case LOCAL_LVM_INSERTITEMW: {
            if (g_lv_row_count >= MAX_LV_ROWS) {
                return -1;
            }
            const LOCAL_LVITEMW *lvi = (const LOCAL_LVITEMW *)(uintptr_t)lp;
            int idx = g_lv_row_count++;
            memset(&g_lv_rows[idx], 0, sizeof(g_lv_rows[idx]));
            copy_wstr_bounded(g_lv_rows[idx].sub[0], 128, lvi->pszText);
            g_lv_rows[idx].lParam = (lvi->mask & LOCAL_LVIF_PARAM) ? lvi->lParam : 0;
            return idx;
        }
        case LOCAL_LVM_SETITEMTEXTW: {
            const LOCAL_LVITEMW *lvi = (const LOCAL_LVITEMW *)(uintptr_t)lp;
            int row = (int)wp;
            if (row < 0 || row >= g_lv_row_count || lvi->iSubItem < 0 || lvi->iSubItem >= 5) {
                return 0;
            }
            copy_wstr_bounded(g_lv_rows[row].sub[lvi->iSubItem], 128, lvi->pszText);
            return 1;
        }
        case LOCAL_LVM_GETNEXTITEM: {
            if (lp == (LPARAM)LOCAL_LVNI_SELECTED) {
                return g_lv_selected;
            }
            return -1;
        }
        case LOCAL_LVM_GETITEMTEXTW: {
            LOCAL_LVITEMW *lvi = (LOCAL_LVITEMW *)(uintptr_t)lp;
            int row = (int)wp;
            if (row < 0 || row >= g_lv_row_count || lvi->iSubItem < 0 || lvi->iSubItem >= 5 || lvi->cchTextMax <= 0) {
                return 0;
            }
            copy_wstr_bounded(lvi->pszText, (size_t)lvi->cchTextMax, g_lv_rows[row].sub[lvi->iSubItem]);
            return (LRESULT)wcslen(lvi->pszText);
        }
        case LOCAL_LVM_GETITEMW: {
            LOCAL_LVITEMW *lvi = (LOCAL_LVITEMW *)(uintptr_t)lp;
            if (lvi->iItem < 0 || lvi->iItem >= g_lv_row_count) {
                return 0;
            }
            if (lvi->mask & LOCAL_LVIF_PARAM) {
                lvi->lParam = g_lv_rows[lvi->iItem].lParam;
            }
            return 1;
        }
        case LOCAL_LVM_FINDITEMW: {
            const LOCAL_LVFINDINFOW *lvfi = (const LOCAL_LVFINDINFOW *)(uintptr_t)lp;
            int start = (wp == (WPARAM)-1) ? 0 : (int)wp + 1;
            for (int i = start; i < g_lv_row_count; ++i) {
                if (lvfi->psz && _wcsicmp(g_lv_rows[i].sub[0], lvfi->psz) == 0) {
                    return i;
                }
            }
            return -1;
        }
        case LOCAL_LVM_SETITEMW: {
            const LOCAL_LVITEMW *lvi = (const LOCAL_LVITEMW *)(uintptr_t)lp;
            if ((lvi->mask & LOCAL_LVIF_STATE) &&
                (lvi->stateMask & LOCAL_LVIS_SELECTED) &&
                (lvi->state & LOCAL_LVIS_SELECTED) &&
                lvi->iItem >= 0 && lvi->iItem < g_lv_row_count) {
                g_lv_selected = lvi->iItem;
                return 1;
            }
            return 0;
        }
        default:
            return g_pDefWindowProcW(hwnd, msg, wp, lp);
    }
}

/* In-memory DLGTEMPLATE builder for SelectTransDlg */
static void put_u16(BYTE *buf, size_t *pos, WORD v) {
    memcpy(buf + *pos, &v, sizeof(v));
    *pos += sizeof(v);
}

static void put_u32(BYTE *buf, size_t *pos, DWORD v) {
    memcpy(buf + *pos, &v, sizeof(v));
    *pos += sizeof(v);
}

static void put_wstr_z(BYTE *buf, size_t *pos, LPCWSTR s) {
    size_t len = wcslen(s) + 1;
    memcpy(buf + *pos, s, len * sizeof(WCHAR));
    *pos += len * sizeof(WCHAR);
}

static void align4(BYTE *buf, size_t *pos) {
    while ((*pos & 3u) != 0) {
        buf[(*pos)++] = 0;
    }
}

static void build_select_trans_dlg_template(BYTE *buf, size_t cap) {
    memset(buf, 0, cap);
    size_t pos = 0;
    put_u32(buf, &pos, WS_POPUP | WS_VISIBLE | WS_CAPTION);
    put_u32(buf, &pos, 0);
    put_u16(buf, &pos, 1); /* 1 control: ListBox 0x463 */
    put_u16(buf, &pos, 0);
    put_u16(buf, &pos, 0);
    put_u16(buf, &pos, 200);
    put_u16(buf, &pos, 120);
    put_u16(buf, &pos, 0); /* menu */
    put_u16(buf, &pos, 0); /* class */
    put_wstr_z(buf, &pos, L"Select Translator");

    align4(buf, &pos);
    put_u32(buf, &pos, WS_CHILD | WS_VISIBLE | LBS_NOTIFY | LBS_HASSTRINGS);
    put_u32(buf, &pos, 0);
    put_u16(buf, &pos, 8);
    put_u16(buf, &pos, 8);
    put_u16(buf, &pos, 160);
    put_u16(buf, &pos, 80);
    put_u16(buf, &pos, LOCAL_IDC_TRANS_LIST);
    put_u16(buf, &pos, 0xffff);
    put_u16(buf, &pos, 0x0083); /* ListBox atom */
    put_wstr_z(buf, &pos, L"");
    put_u16(buf, &pos, 0);
}

int main(void) {
    HMODULE cp = LoadLibraryW(L"odbccp32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    CHECK(cp && u32 && is_port_builtin(cp) && is_port_builtin(u32));

    /* 1. Verify exact name + ordinal bindings and withheld #30 stub presence. */
    FARPROC pTransByName = GetProcAddress(cp, "SelectTransDlg");
    FARPROC pTransByOrd = GetProcAddress(cp, MAKEINTRESOURCEA(112));
    CHECK(pTransByName != NULL && pTransByName == pTransByOrd);

    FARPROC pDrvLvByName = GetProcAddress(cp, "SQLLoadDriverListBox");
    FARPROC pDrvLvByOrd = GetProcAddress(cp, MAKEINTRESOURCEA(231));
    CHECK(pDrvLvByName != NULL && pDrvLvByName == pDrvLvByOrd);

    FARPROC pDsnLvByName = GetProcAddress(cp, "SQLLoadDataSourcesListBox");
    FARPROC pDsnLvByOrd = GetProcAddress(cp, MAKEINTRESOURCEA(232));
    CHECK(pDsnLvByName != NULL && pDsnLvByName == pDsnLvByOrd);

    FARPROC pCreateExA = GetProcAddress(cp, "SQLCreateDataSourceEx");
    FARPROC pCreateExAOrd = GetProcAddress(cp, MAKEINTRESOURCEA(30));
    CHECK(pCreateExA != NULL && pCreateExA == pCreateExAOrd);

    fn_SelectTransDlg pSelectTransDlg = (fn_SelectTransDlg)(void *)pTransByName;
    fn_SQLLoadDriverListBox pSQLLoadDriverListBox = (fn_SQLLoadDriverListBox)(void *)pDrvLvByName;
    fn_SQLLoadDataSourcesListBox pSQLLoadDataSourcesListBox =
        (fn_SQLLoadDataSourcesListBox)(void *)pDsnLvByName;

    GET(cp, fn_SQLWritePrivateProfileStringW, SQLWritePrivateProfileStringW);
    GET(cp, fn_SQLInstallDriverExW, SQLInstallDriverExW);
    GET(cp, fn_SQLWriteDSNToIniW, SQLWriteDSNToIniW);
    GET(cp, fn_SQLRemoveDSNFromIniW, SQLRemoveDSNFromIniW);
    GET(cp, fn_SQLSetConfigMode, SQLSetConfigMode);
    GET(cp, fn_SQLInstallerErrorW, SQLInstallerErrorW);

    GET(u32, fn_RegisterClassW, RegisterClassW);
    GET(u32, fn_UnregisterClassW, UnregisterClassW);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_DefWindowProcW, DefWindowProcW);
    GET(u32, fn_SendMessageW, SendMessageW);
    GET(u32, fn_PeekMessageA, PeekMessageA);
    GET(u32, fn_CreateDialogIndirectParamW, CreateDialogIndirectParamW);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetWindowLongPtrW, GetWindowLongPtrW);
    GET(u32, fn_GetFocus, GetFocus);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_IsWindowVisible, IsWindowVisible);
    g_pDefWindowProcW = pDefWindowProcW;

    /* Verify our guest .exe exports ConfigTranslator and obtain its path. */
    WCHAR exe_path[MAX_PATH] = {0};
    DWORD exe_len = GetModuleFileNameW(NULL, exe_path, MAX_PATH);
    CHECK(exe_len > 0 && exe_len < MAX_PATH);
    CHECK(GetProcAddress(GetModuleHandleW(NULL), "ConfigTranslator") != NULL);

    /* 2. SelectTransDlg (#112): negative guards, unaligned lParam, exact prefix match,
     *    LBN_DBLCLK post, live guest ConfigTranslator callback accept/reject,
     *    <No Translator> clear, and IDCANCEL error queue. */
    CHECK(pSelectTransDlg(NULL, WM_INITDIALOG, 0, 0) == 0);
    CHECK(pSelectTransDlg((HWND)(uintptr_t)0xdead, WM_COMMAND, IDOK, 0) == 0);

    CHECK(pSQLWritePrivateProfileStringW(L"ODBC Translators", L"GuestTransA", L"Installed", L"ODBCINST.INI"));
    CHECK(pSQLWritePrivateProfileStringW(L"ODBC Translators", L"GuestTransAB", L"Installed", L"ODBCINST.INI"));
    CHECK(pSQLWritePrivateProfileStringW(L"GuestTransA", L"Setup", exe_path, L"ODBCINST.INI"));
    CHECK(pSQLWritePrivateProfileStringW(L"GuestTransA", L"Translator", L"C:\\Translators\\trans_a.dll", L"ODBCINST.INI"));
    CHECK(pSQLWritePrivateProfileStringW(L"GuestTransAB", L"Setup", exe_path, L"ODBCINST.INI"));
    CHECK(pSQLWritePrivateProfileStringW(L"GuestTransAB", L"Translator", L"C:\\Translators\\trans_ab.dll", L"ODBCINST.INI"));

    BYTE dlg_tmpl[256];
    build_select_trans_dlg_template(dlg_tmpl, sizeof(dlg_tmpl));

    WCHAR name_buf[64];
    WCHAR path_buf[64];
    wcscpy(name_buf, L"GuestTransA");
    wcscpy(path_buf, L"UNCHANGED");

    BYTE raw_outs[20];
    memset(raw_outs, 0x5A, sizeof(raw_outs));
    WORD init_w = 0x1234u;
    DWORD init_opt = 0x11223344u;
    memcpy(raw_outs + 1, &init_w, sizeof(WORD));
    memcpy(raw_outs + 5, &init_w, sizeof(WORD));
    memcpy(raw_outs + 9, &init_opt, sizeof(DWORD));

    LOCAL_SELECT_TRANS_PARAMS stp;
    memset(&stp, 0, sizeof(stp));
    stp.lpszName = name_buf;
    stp.cbNameMax = 64;
    stp.pcbNameOut = (WORD *)(void *)(raw_outs + 1);
    stp.lpszPath = path_buf;
    stp.cbPathMax = 64;
    stp.pcbPathOut = (WORD *)(void *)(raw_outs + 5);
    stp.pvOption = (DWORD *)(void *)(raw_outs + 9);

    BYTE raw_stp[sizeof(LOCAL_SELECT_TRANS_PARAMS) + 2];
    memset(raw_stp, 0xA5, sizeof(raw_stp));
    memcpy(raw_stp + 1, &stp, sizeof(stp));
    LPARAM unaligned_stp = (LPARAM)(uintptr_t)(raw_stp + 1);

    HWND hdlg = pCreateDialogIndirectParamW(
        NULL,
        (LPCDLGTEMPLATEW)(const void *)dlg_tmpl,
        NULL,
        (DLGPROC)(void *)pSelectTransDlg,
        unaligned_stp
    );
    CHECK(hdlg != NULL);
    CHECK(pGetWindowLongPtrW(hdlg, GWLP_USERDATA) == unaligned_stp);

    HWND hlist = pGetDlgItem(hdlg, (int)LOCAL_IDC_TRANS_LIST);
    CHECK(hlist != NULL);
    CHECK(pGetFocus() == hlist);

    WCHAR item0[64] = {0};
    CHECK(pSendMessageW(hlist, LB_GETTEXT, 0, (LPARAM)(uintptr_t)item0) > 0);
    CHECK(wcscmp(item0, L"<No Translator>") == 0);

    LRESULT cur_sel = pSendMessageW(hlist, LB_GETCURSEL, 0, 0);
    CHECK(cur_sel > 0);
    WCHAR cur_text[64] = {0};
    CHECK(pSendMessageW(hlist, LB_GETTEXT, (WPARAM)cur_sel, (LPARAM)(uintptr_t)cur_text) > 0);
    CHECK(wcscmp(cur_text, L"GuestTransA") == 0);

    CHECK(pSelectTransDlg(hdlg, WM_USER + 7, 0, 0) == 0);
    CHECK(pSelectTransDlg(hdlg, WM_COMMAND, 9999, 0) == 0);
    CHECK(pSelectTransDlg(hdlg, WM_COMMAND, LOCAL_IDHELP_ODBC, 0) == 1);

    /* LBN_DBLCLK posts WM_COMMAND(IDOK). */
    CHECK(pSelectTransDlg(hdlg, WM_COMMAND, MAKEWPARAM(LOCAL_IDC_TRANS_LIST, LBN_DBLCLK), (LPARAM)(uintptr_t)hlist) == 1);
    MSG posted;
    memset(&posted, 0, sizeof(posted));
    CHECK(pPeekMessageA(&posted, hdlg, WM_COMMAND, WM_COMMAND, PM_REMOVE));
    CHECK(posted.message == WM_COMMAND && posted.wParam == IDOK);

    /* First IDOK: ConfigTranslator returns FALSE -> dialog remains open, outputs unchanged. */
    g_trans_calls = 0;
    g_trans_accept = FALSE;
    CHECK(pIsWindowVisible(hdlg));
    CHECK(pSelectTransDlg(hdlg, WM_COMMAND, IDOK, 0) == 1);
    CHECK(g_trans_calls == 1);
    CHECK(g_trans_seen_hwnd == hdlg);
    CHECK(g_trans_seen_in_opt == 0x11223344u);
    CHECK(pIsWindowVisible(hdlg));
    CHECK(wcscmp(path_buf, L"UNCHANGED") == 0);

    /* Second IDOK: ConfigTranslator returns TRUE -> outputs updated, dialog ends. */
    g_trans_accept = TRUE;
    g_trans_next_out_opt = 0x55667788u;
    CHECK(pSelectTransDlg(hdlg, WM_COMMAND, IDOK, 0) == 1);
    CHECK(g_trans_calls == 2);
    CHECK(!pIsWindowVisible(hdlg));
    CHECK(wcscmp(name_buf, L"GuestTransA") == 0);
    CHECK(wcscmp(path_buf, L"C:\\Translators\\trans_a.dll") == 0);

    WORD out_name_len = 0, out_path_len = 0;
    DWORD out_opt = 0;
    memcpy(&out_name_len, raw_outs + 1, sizeof(WORD));
    memcpy(&out_path_len, raw_outs + 5, sizeof(WORD));
    memcpy(&out_opt, raw_outs + 9, sizeof(DWORD));
    CHECK(out_name_len == 11u);
    CHECK(out_path_len == 26u);
    CHECK(out_opt == 0x55667788u);
    CHECK(raw_outs[0] == 0x5A && raw_outs[3] == 0x5A && raw_outs[7] == 0x5A && raw_outs[13] == 0x5A);
    CHECK(raw_stp[0] == 0xA5 && raw_stp[sizeof(raw_stp) - 1] == 0xA5);
    CHECK(pDestroyWindow(hdlg));

    /* Third dialog: selecting <No Translator> clears *pcbNameOut and *pcbPathOut. */
    HWND hdlg_none = pCreateDialogIndirectParamW(
        NULL,
        (LPCDLGTEMPLATEW)(const void *)dlg_tmpl,
        NULL,
        (DLGPROC)(void *)pSelectTransDlg,
        unaligned_stp
    );
    CHECK(hdlg_none != NULL);
    HWND hlist_none = pGetDlgItem(hdlg_none, (int)LOCAL_IDC_TRANS_LIST);
    CHECK(pSendMessageW(hlist_none, LB_SETCURSEL, 0, 0) == 0);
    CHECK(pSelectTransDlg(hdlg_none, WM_COMMAND, IDOK, 0) == 1);
    memcpy(&out_name_len, raw_outs + 1, sizeof(WORD));
    memcpy(&out_path_len, raw_outs + 5, sizeof(WORD));
    CHECK(out_name_len == 0u && out_path_len == 0u);
    CHECK(!pIsWindowVisible(hdlg_none));
    CHECK(pDestroyWindow(hdlg_none));

    /* Fourth dialog: inaccessible lParam safely ignored; IDCANCEL posts ODBC_ERROR_USER_CANCELED. */
    HWND hdlg_cancel = pCreateDialogIndirectParamW(
        NULL,
        (LPCDLGTEMPLATEW)(const void *)dlg_tmpl,
        NULL,
        (DLGPROC)(void *)pSelectTransDlg,
        (LPARAM)0x1234
    );
    CHECK(hdlg_cancel != NULL);
    CHECK(pSelectTransDlg(hdlg_cancel, WM_COMMAND, IDCANCEL, 0) == 1);
    DWORD err_code = 0;
    CHECK(pSQLInstallerErrorW(1, &err_code, NULL, 0, NULL) == LOCAL_SQL_SUCCESS_WITH_INFO);
    CHECK(err_code == LOCAL_ODBC_ERROR_USER_CANCELED);
    CHECK(!pIsWindowVisible(hdlg_cancel));
    CHECK(pDestroyWindow(hdlg_cancel));

    /* 3. SQLLoadDriverListBox (#231) and SQLLoadDataSourcesListBox (#232). */
    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = mock_lv_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroOdbcCp32MockLv";
    CHECK(pRegisterClassW(&wc) != 0);

    HWND hlv = pCreateWindowExW(
        0, wc.lpszClassName, L"MockLV", WS_POPUP | WS_VISIBLE,
        0, 0, 320, 200, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(hlv != NULL);

    /* Negative HWND checks. */
    pSQLLoadDriverListBox(NULL);
    pSQLLoadDriverListBox((HWND)(uintptr_t)0xbeef);
    pSQLLoadDataSourcesListBox(NULL);
    pSQLLoadDataSourcesListBox((HWND)(uintptr_t)0xbeef);

    /* Aborting when column insertion returns -1 inserts zero rows. */
    mock_lv_reset();
    g_lv_fail_col = TRUE;
    pSQLLoadDriverListBox(hlv);
    CHECK(g_lv_col_count == 0 && g_lv_row_count == 0);

    /* Install a real-path guest driver pointing at exe_path (exercises FindFirstFileW + GetDateFormatW). */
    WCHAR drv_spec[512];
    memset(drv_spec, 0, sizeof(drv_spec));
    size_t off = 0;
    const WCHAR *s1 = L"RetailGuestDriver";
    wcscpy(drv_spec + off, s1);
    off += wcslen(s1) + 1;
    wcscpy(drv_spec + off, L"Driver=");
    wcscat(drv_spec + off, exe_path);
    off += wcslen(drv_spec + off) + 1;
    drv_spec[off] = 0;
    WCHAR path_out[MAX_PATH] = {0};
    WORD path_out_len = 0;
    DWORD usage = 0;
    CHECK(pSQLInstallDriverExW(
        drv_spec, NULL, path_out, MAX_PATH, &path_out_len, LOCAL_ODBC_INSTALL_COMPLETE, &usage
    ));

    mock_lv_reset();
    pSQLLoadDriverListBox(hlv);
    LONG_PTR lv_style = pGetWindowLongPtrW(hlv, GWL_STYLE);
    CHECK(((DWORD)lv_style & LOCAL_LVS_TYPEMASK) == LOCAL_LVS_REPORT);
    CHECK(((DWORD)lv_style & LOCAL_DRIVER_STYLE_BITS) == LOCAL_DRIVER_STYLE_BITS);
    CHECK(pIsWindowEnabled(hlv));
    CHECK(g_lv_col_count == 5);
    CHECK(wcscmp(g_lv_col_titles[0], L"Name") == 0);
    CHECK(wcscmp(g_lv_col_titles[1], L"Version") == 0);
    CHECK(wcscmp(g_lv_col_titles[2], L"Company") == 0);
    CHECK(wcscmp(g_lv_col_titles[3], L"File") == 0);
    CHECK(wcscmp(g_lv_col_titles[4], L"Date") == 0);
    CHECK(g_lv_col_cx[0] == 100 && g_lv_width_calls == 5 && g_lv_last_width == LOCAL_LVSCW_AUTOSIZE_USEHEADER);

    int sqlite_idx = find_lv_row(L"SQLite3 ODBC Driver");
    int guest_drv_idx = find_lv_row(L"RetailGuestDriver");
    CHECK(sqlite_idx >= 0 && guest_drv_idx >= 0);
    CHECK(wcscmp(g_lv_rows[sqlite_idx].sub[3], L"WINSQLITE3.DLL") == 0);
    CHECK(wcsstr(g_lv_rows[guest_drv_idx].sub[3], L".EXE") != NULL);
    /* Guest .exe exists on disk -> FindFirstFileW + GetDateFormatW yields a real date, not <Not Marked>. */
    CHECK(g_lv_rows[guest_drv_idx].sub[4][0] != 0);
    CHECK(wcscmp(g_lv_rows[guest_drv_idx].sub[4], L"<Not Marked>") != 0);

    /* Data sources ListView: User DSN, selection restore, System DSN, Both DSN, Empty. */
    CHECK(pSQLWriteDSNToIniW(L"GuestDsnA", L"SQLite3 ODBC Driver"));
    CHECK(pSQLWriteDSNToIniW(L"GuestDsnB", L"UninstalledDrv"));
    CHECK(pSQLWritePrivateProfileStringW(
        L"ODBC Data Sources", L"OverlongDsnNameExceeding32CharsXX", L"SQLite3 ODBC Driver", L"ODBC.INI"
    ));

    CHECK(pSQLSetConfigMode(LOCAL_ODBC_USER_DSN));
    mock_lv_reset();
    pSQLLoadDataSourcesListBox(hlv);
    CHECK(g_lv_delete_all_calls == 1);
    CHECK(g_lv_row_count == 2);
    CHECK(pIsWindowEnabled(hlv));
    int dsn_a = find_lv_row(L"GuestDsnA");
    int dsn_b = find_lv_row(L"GuestDsnB");
    CHECK(dsn_a >= 0 && dsn_b >= 0);
    CHECK(g_lv_rows[dsn_a].lParam == 0x06);
    CHECK(wcscmp(g_lv_rows[dsn_a].sub[1], L"64-bit") == 0);
    CHECK(wcscmp(g_lv_rows[dsn_a].sub[2], L"SQLite3 ODBC Driver") == 0);
    CHECK(g_lv_rows[dsn_b].lParam == 0x04);
    CHECK(wcscmp(g_lv_rows[dsn_b].sub[1], L"N/A") == 0);
    CHECK(wcscmp(g_lv_rows[dsn_b].sub[2], L"UninstalledDrv") == 0);
    CHECK(g_lv_selected == 0);

    /* Reload preserves selection on GuestDsnB. */
    g_lv_selected = dsn_b;
    pSQLLoadDataSourcesListBox(hlv);
    CHECK(g_lv_selected == dsn_b);

    /* System DSN mode uses 0x0c base flags. */
    CHECK(pSQLSetConfigMode(LOCAL_ODBC_SYSTEM_DSN));
    pSQLLoadDataSourcesListBox(hlv);
    dsn_a = find_lv_row(L"GuestDsnA");
    dsn_b = find_lv_row(L"GuestDsnB");
    CHECK(dsn_a >= 0 && dsn_b >= 0);
    CHECK(g_lv_rows[dsn_a].lParam == 0x0e && wcscmp(g_lv_rows[dsn_a].sub[1], L"64-bit") == 0);
    CHECK(g_lv_rows[dsn_b].lParam == 0x0c && wcscmp(g_lv_rows[dsn_b].sub[1], L"N/A") == 0);

    /* ODBC_BOTH_DSN clears list and aborts insertion (retail 0x1800100d2). */
    CHECK(pSQLSetConfigMode(LOCAL_ODBC_BOTH_DSN));
    pSQLLoadDataSourcesListBox(hlv);
    CHECK(g_lv_row_count == 0);

    /* Empty DSN list under ODBC_USER_DSN disables the ListView. */
    CHECK(pSQLRemoveDSNFromIniW(L"GuestDsnA"));
    CHECK(pSQLRemoveDSNFromIniW(L"GuestDsnB"));
    CHECK(pSQLWritePrivateProfileStringW(
        L"ODBC Data Sources", L"OverlongDsnNameExceeding32CharsXX", NULL, L"ODBC.INI"
    ));
    CHECK(pSQLSetConfigMode(LOCAL_ODBC_USER_DSN));
    pSQLLoadDataSourcesListBox(hlv);
    CHECK(g_lv_row_count == 0);
    CHECK(!pIsWindowEnabled(hlv));
    CHECK(pSQLSetConfigMode(LOCAL_ODBC_BOTH_DSN));

    CHECK(pDestroyWindow(hlv));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(cp));

    puts("PASS zero_odbccp32_retail");
    return 0;
}
