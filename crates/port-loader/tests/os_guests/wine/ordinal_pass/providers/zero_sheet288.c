// Dynamic Win64 guest checks for modal comctl32/comctl32_v6 PropertySheetW
// and PropertySheetA (one Win64 HPROPSHEETPAGE) and end-to-end shlwapi.dll
// #383 ZoneConfigureW integration with a synthetic guest inetcpl.cpl PE32+
// module. Strictly guest-local; creates and removes its own temp directory and
// synthetic test modules.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GUARD_STRIDE                             0x4000u
#define G_ERROR_INVALID_HANDLE                   6u
#define G_ERROR_INVALID_DATA                     13u
#define G_ERROR_NOT_SUPPORTED                    50u
#define G_ERROR_INVALID_PARAMETER                87u
#define G_ERROR_NOACCESS                         998u
#define G_ERROR_INVALID_WINDOW_HANDLE            1400u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_PSH_PROPTITLE                          0x00000001u
#define G_PSH_PROPSHEETPAGE                      0x00000008u
#define G_PSH_WIZARD                             0x00000020u
#define G_PSH_NOAPPLYNOW                         0x00000080u
#define G_PSH_USECALLBACK                        0x00000100u
#define G_PSH_MODELESS                           0x00000400u

#define G_PSP_DLGINDIRECT                        0x00000001u
#define G_PSP_USEHICON                           0x00000002u
#define G_PSP_USETITLE                           0x00000008u
#define G_PSP_USECALLBACK                        0x00000080u

#define G_PSCB_INITIALIZED                       1u
#define G_PSCB_PRECREATE                         2u

#define G_PSPCB_RELEASE                          1u
#define G_PSPCB_CREATE                           2u

#define G_PSN_SETACTIVE                          ((UINT)(0u - 200u))
#define G_PSN_KILLACTIVE                         ((UINT)(0u - 201u))
#define G_PSN_APPLY                              ((UINT)(0u - 202u))
#define G_PSN_RESET                              ((UINT)(0u - 203u))
#define G_PSN_QUERYCANCEL                        ((UINT)(0u - 209u))

#define G_PSNRET_NOERROR                         0
#define G_PSNRET_INVALID                         1

#define G_PSM_CHANGED                            (0x0400u + 104u)
#define G_PSM_RESTARTWINDOWS                     (0x0400u + 105u)
#define G_PSM_SETTITLEA                          (0x0400u + 111u)
#define G_PSM_PRESSBUTTON                        (0x0400u + 113u)
#define G_PSM_GETTABCONTROL                      (0x0400u + 116u)
#define G_PSM_GETCURRENTPAGEHWND                 (0x0400u + 118u)
#define G_PSM_HWNDTOINDEX                        (0x0400u + 129u)
#define G_PSM_INDEXTOHWND                        (0x0400u + 130u)

#define G_PSBTN_OK                               3u
#define G_PSBTN_APPLYNOW                         4u
#define G_PSBTN_CANCEL                           5u

#define G_IDOK                                   1
#define G_IDCANCEL                               2
#define G_ID_PSRESTARTWINDOWS                    2

#define G_WM_DESTROY                             0x0002u
#define G_WM_CLOSE                               0x0010u
#define G_WM_NOTIFY                              0x004Eu
#define G_WM_INITDIALOG                          0x0110u
#define G_WM_COMMAND                             0x0111u
#define G_DWLP_MSGRESULT                         0

#define G_TCM_GETITEMCOUNT                       0x1304u
#define G_TCM_GETITEMA                           0x1305u
#define G_TCM_GETCURSEL                          0x130Bu
#define G_TCM_GETITEMW                           0x133Cu
#define G_TCIF_TEXT                              0x0001u

#define G_WS_POPUP                               0x80000000u
#define G_WS_CHILD                               0x40000000u
#define G_WS_VISIBLE                             0x10000000u
#define G_WS_CAPTION                             0x00C00000u

#define G_IDS_ZONE_CAPTION                       0x011Au
#define G_IDS_ZONE_TAB                           0x011Bu

typedef struct {
    DWORD      dwSize;
    DWORD      dwFlags;
    HINSTANCE  hInstance;
    uintptr_t  pszTemplate;
    uintptr_t  pszIcon;
    uintptr_t  pszTitle;
    uintptr_t  pfnDlgProc;
    intptr_t   lParam;
    uintptr_t  pfnCallback;
    UINT      *pcRefParent;
    uintptr_t  pszHeaderTitle;
    uintptr_t  pszHeaderSubTitle;
    HANDLE     hActCtx;
    uintptr_t  hbmHeader;
    uint64_t   customTag;
} EXT_PSP_W;

typedef struct {
    DWORD      dwSize;
    DWORD      dwFlags;
    HINSTANCE  hInstance;
    uintptr_t  pszTemplate;
    uintptr_t  pszIcon;
    uintptr_t  pszTitle;
    uintptr_t  pfnDlgProc;
    intptr_t   lParam;
    uintptr_t  pfnCallback;
    UINT      *pcRefParent;
} V1_PSP_W;

typedef struct {
    DWORD      dwSize;
    DWORD      dwFlags;
    HWND       hwndParent;
    HINSTANCE  hInstance;
    uintptr_t  hIcon;
    uintptr_t  pszCaption;
    UINT       nPages;
    UINT       padPages;
    uintptr_t  nStartPage;
    uintptr_t *phpage;
    uintptr_t  pfnCallback;
    uintptr_t  hbmWatermark;
    uintptr_t  hplWatermark;
    uintptr_t  hbmHeader;
} PSH_V2_W;

typedef struct {
    DWORD      dwSize;
    DWORD      dwFlags;
    HWND       hwndParent;
    HINSTANCE  hInstance;
    uintptr_t  hIcon;
    uintptr_t  pszCaption;
    UINT       nPages;
    UINT       padPages;
    uintptr_t  nStartPage;
    uintptr_t *phpage;
    uintptr_t  pfnCallback;
} PSH_V1_W;

typedef struct {
    HWND       hwndFrom;
    uintptr_t  idFrom;
    UINT       code;
    DWORD      pad0;
} G_NMHDR;

typedef struct {
    G_NMHDR    hdr;
    LPARAM     lParam;
} G_PSHNOTIFY;

typedef struct {
    UINT       mask;
    DWORD      dwState;
    DWORD      dwStateMask;
    DWORD      pad0;
    LPWSTR     pszText;
    int        cchTextMax;
    int        iImage;
    LPARAM     lParam;
} G_TCITEMW;

typedef struct {
    UINT       mask;
    DWORD      dwState;
    DWORD      dwStateMask;
    DWORD      pad0;
    LPSTR      pszText;
    int        cchTextMax;
    int        iImage;
    LPARAM     lParam;
} G_TCITEMA;

typedef struct {
    DWORD      cbSize;
    DWORD      dwFlags;
    LPCWSTR    pszUrl;
    BYTE       reserved[48];
} G_IEPROPSHEETINFO;

_Static_assert(sizeof(V1_PSP_W) == 0x48, "V1_PSP_W size");
_Static_assert(sizeof(EXT_PSP_W) == 0x70, "EXT_PSP_W size");
_Static_assert(sizeof(PSH_V1_W) == 0x48, "PSH_V1_W size");
_Static_assert(sizeof(PSH_V2_W) == 0x60, "PSH_V2_W size");
_Static_assert(sizeof(G_PSHNOTIFY) == 0x20, "PSHNOTIFY size");
_Static_assert(sizeof(G_TCITEMW) == 0x28, "TCITEMW size");
_Static_assert(offsetof(G_TCITEMW, pszText) == 0x10, "TCITEMW pszText");
_Static_assert(sizeof(G_TCITEMA) == 0x28, "TCITEMA size");
_Static_assert(offsetof(G_TCITEMA, pszText) == 0x10, "TCITEMA pszText");

typedef uintptr_t (WINAPI *fn_CreatePSP)(const void *);
typedef BOOL      (WINAPI *fn_DestroyPSP)(uintptr_t);
typedef intptr_t  (WINAPI *fn_PropertySheet)(const void *);
typedef void      (WINAPI *fn_ZoneConfigureW)(HWND, LPCWSTR);
typedef BOOL      (WINAPI *fn_AddPage)(uintptr_t, LPARAM);

typedef HWND      (WINAPI *fn_GetParent)(HWND);
typedef HWND      (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int       (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef int       (WINAPI *fn_GetWindowTextA)(HWND, LPSTR, int);
typedef LRESULT   (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT   (WINAPI *fn_SendMessageA)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL      (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL      (WINAPI *fn_PostMessageA)(HWND, UINT, WPARAM, LPARAM);
typedef LONG_PTR  (WINAPI *fn_SetWindowLongPtrW)(HWND, int, LONG_PTR);
typedef LONG_PTR  (WINAPI *fn_SetWindowLongPtrA)(HWND, int, LONG_PTR);
typedef int       (WINAPI *fn_LoadStringW)(HINSTANCE, UINT, LPWSTR, int);
typedef BOOL      (WINAPI *fn_IsWindowUnicode)(HWND);

static fn_CreatePSP        g_CreatePSPW = NULL;
static fn_CreatePSP        g_CreatePSPA = NULL;
static fn_DestroyPSP       g_DestroyPSP = NULL;
static fn_PropertySheet    g_PropertySheetW = NULL;
static fn_PropertySheet    g_PropertySheetA = NULL;
static fn_GetParent        g_GetParent = NULL;
static fn_GetDlgItem       g_GetDlgItem = NULL;
static fn_GetWindowTextW   g_GetWindowTextW = NULL;
static fn_GetWindowTextA   g_GetWindowTextA = NULL;
static fn_SendMessageW     g_SendMessageW = NULL;
static fn_SendMessageA     g_SendMessageA = NULL;
static fn_PostMessageW     g_PostMessageW = NULL;
static fn_PostMessageA     g_PostMessageA = NULL;
static fn_SetWindowLongPtrW g_SetWindowLongPtrW = NULL;
static fn_SetWindowLongPtrA g_SetWindowLongPtrA = NULL;
static fn_LoadStringW      g_LoadStringW = NULL;
static fn_IsWindowUnicode  g_IsWindowUnicode = NULL;

// Shared minimal DLGTEMPLATE builder (WS_POPUP | WS_CAPTION | WS_VISIBLE + 1 static control).
static size_t build_page_template(uint16_t *out, const WCHAR *title) {
    size_t n = 0;
    DWORD style = G_WS_POPUP | G_WS_CAPTION | G_WS_VISIBLE;
    out[n++] = (uint16_t)(style & 0xFFFFu);
    out[n++] = (uint16_t)(style >> 16);
    out[n++] = 0;
    out[n++] = 0;
    out[n++] = 1; // cdit
    out[n++] = 8;
    out[n++] = 8;
    out[n++] = 200;
    out[n++] = 90;
    out[n++] = 0; // menu
    out[n++] = 0; // class
    for (size_t i = 0; title[i] != 0; i++) {
        out[n++] = title[i];
    }
    out[n++] = 0;
    if (n & 1u) {
        out[n++] = 0;
    }
    DWORD istyle = G_WS_CHILD | G_WS_VISIBLE;
    out[n++] = (uint16_t)(istyle & 0xFFFFu);
    out[n++] = (uint16_t)(istyle >> 16);
    out[n++] = 0;
    out[n++] = 0;
    out[n++] = 6;
    out[n++] = 6;
    out[n++] = 140;
    out[n++] = 12;
    out[n++] = 1001;
    out[n++] = 0xFFFFu;
    out[n++] = 0x0082u; // Static
    static const WCHAR kLbl[] = L"Zone Control";
    for (size_t i = 0; kLbl[i] != 0; i++) {
        out[n++] = kLbl[i];
    }
    out[n++] = 0;
    out[n++] = 0; // creation data
    return n;
}

static uint16_t g_page_tmpl[128];
static uint16_t g_inner_tmpl[128];

typedef struct {
    int        mode;
    int        seq_len;
    int        seq[32];
    int        setactive_count;
    int        kill_count;
    int        apply_count;
    int        querycancel_count;
    int        destroy_before_release;
    int        saw_destroy;
    int        had_child_ctrl;
    int        handle_consumed_in_cb;
    int        tab_count;
    int        tab_cursel;
    intptr_t   inner_ret;
    uintptr_t  tracked_hpage;
    WCHAR      sheet_caption[128];
    WCHAR      init_caption[128];
    WCHAR      init_psp_title[128];
    WCHAR      tab_text[128];
    int        sheet_is_unicode;
    int        page_is_unicode;
    char       sheet_caption_a[128];
    char       init_caption_a[128];
    char       updated_caption_a[128];
    char       init_psp_title_a[128];
    char       init_psp_tmpl_a[128];
    char       tab_text_a[128];
    BYTE      *revoke_page;
} TestState;

enum {
    EV_PSCB_PRECREATE   = 1,
    EV_PSPCB_CREATE     = 2,
    EV_PSCB_INITIALIZED = 3,
    EV_PAGE_INIT        = 4,
    EV_SETACTIVE        = 5,
    EV_KILLACTIVE       = 6,
    EV_APPLY_0          = 7,
    EV_APPLY_1          = 8,
    EV_QUERYCANCEL      = 9,
    EV_RESET_0          = 10,
    EV_RESET_1          = 11,
    EV_PAGE_DESTROY     = 12,
    EV_PSPCB_RELEASE    = 13,
    EV_INNER_INIT       = 14,
    EV_INNER_APPLY      = 15
};

static TestState g_st;

static void reset_state(int mode) {
    memset(&g_st, 0, sizeof(g_st));
    g_st.mode = mode;
}

static void record_ev(int ev) {
    if (g_st.seq_len < 32) {
        g_st.seq[g_st.seq_len++] = ev;
    }
}

static int CALLBACK guest_sheet_cb(HWND hwnd, UINT msg, LPARAM lparam) {
    if (msg == G_PSCB_PRECREATE) {
        if (lparam != 0) {
            record_ev(EV_PSCB_PRECREATE);
        }
    } else if (msg == G_PSCB_INITIALIZED) {
        if (hwnd != NULL) {
            g_GetWindowTextW(hwnd, g_st.sheet_caption, 128);
            record_ev(EV_PSCB_INITIALIZED);
        }
    }
    return 0;
}

static UINT CALLBACK guest_page_cb(HWND hwnd, UINT msg, EXT_PSP_W *ppsp) {
    (void)hwnd;
    if (!ppsp || ppsp->customTag != 0xCAFE288012345678ULL) {
        return 0u;
    }
    if (msg == G_PSPCB_CREATE) {
        if (g_st.tracked_hpage != 0u) {
            g_st.handle_consumed_in_cb = (g_DestroyPSP(g_st.tracked_hpage) == FALSE) ? 1 : 0;
        }
        record_ev(EV_PSPCB_CREATE);
        if (g_st.mode == 5) {
            return 0u; // veto page creation
        }
        return 1u;
    }
    if (msg == G_PSPCB_RELEASE) {
        g_st.destroy_before_release = g_st.saw_destroy;
        record_ev(EV_PSPCB_RELEASE);
        return 1u;
    }
    return 1u;
}

static INT_PTR CALLBACK guest_inner_dlg_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    (void)hwnd;
    (void)wp;
    if (msg == G_WM_INITDIALOG) {
        const V1_PSP_W *psp = (const V1_PSP_W *)(uintptr_t)lp;
        if (psp && psp->lParam == 0x2222) {
            record_ev(EV_INNER_INIT);
        }
        return TRUE;
    }
    if (msg == G_WM_NOTIFY) {
        const G_PSHNOTIFY *n = (const G_PSHNOTIFY *)(uintptr_t)lp;
        if (n->hdr.code == G_PSN_SETACTIVE) {
            g_PostMessageW(n->hdr.hwndFrom, G_PSM_PRESSBUTTON, G_PSBTN_OK, 0);
            return TRUE;
        }
        if (n->hdr.code == G_PSN_APPLY) {
            if (n->lParam == 1) {
                record_ev(EV_INNER_APPLY);
            }
            return TRUE;
        }
    }
    return FALSE;
}

static INT_PTR CALLBACK guest_page_dlg_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    (void)wp;
    if (msg == G_WM_INITDIALOG) {
        const EXT_PSP_W *ext = (const EXT_PSP_W *)(uintptr_t)lp;
        if (ext && ext->lParam == 0x13572468 && ext->customTag == 0xCAFE288012345678ULL) {
            if (ext->pszTitle > 0xFFFFu) {
                wcsncpy(g_st.init_psp_title, (LPCWSTR)ext->pszTitle, 127);
                g_st.init_psp_title[127] = 0;
            }
            HWND sheet = g_GetParent(hwnd);
            g_GetWindowTextW(sheet, g_st.init_caption, 128);
            g_st.had_child_ctrl = (g_GetDlgItem(hwnd, 1001) != NULL) ? 1 : 0;

            HWND tab = (HWND)(uintptr_t)g_SendMessageW(sheet, G_PSM_GETTABCONTROL, 0, 0);
            if (tab) {
                g_st.tab_count = (int)g_SendMessageW(tab, G_TCM_GETITEMCOUNT, 0, 0);
                g_st.tab_cursel = (int)g_SendMessageW(tab, G_TCM_GETCURSEL, 0, 0);
                G_TCITEMW tci;
                memset(&tci, 0, sizeof(tci));
                tci.mask = G_TCIF_TEXT;
                tci.pszText = g_st.tab_text;
                tci.cchTextMax = 128;
                g_SendMessageW(tab, G_TCM_GETITEMW, 0, (LPARAM)(uintptr_t)&tci);
            }
            record_ev(EV_PAGE_INIT);
        }
        return TRUE;
    }
    if (msg == G_WM_DESTROY) {
        g_st.saw_destroy = 1;
        record_ev(EV_PAGE_DESTROY);
        return FALSE;
    }
    if (msg == G_WM_NOTIFY) {
        const G_PSHNOTIFY *n = (const G_PSHNOTIFY *)(uintptr_t)lp;
        HWND sheet = n->hdr.hwndFrom;
        if (n->hdr.code == G_PSN_SETACTIVE) {
            int sa = g_st.setactive_count++;
            record_ev(EV_SETACTIVE);
            HWND cur = (HWND)(uintptr_t)g_SendMessageW(sheet, G_PSM_GETCURRENTPAGEHWND, 0, 0);
            LRESULT idx = g_SendMessageW(sheet, G_PSM_HWNDTOINDEX, (WPARAM)(uintptr_t)hwnd, 0);
            HWND by_idx = (HWND)(uintptr_t)g_SendMessageW(sheet, G_PSM_INDEXTOHWND, 0, 0);
            if (cur != hwnd || idx != 0 || by_idx != hwnd) {
                return FALSE;
            }
            if (g_st.mode == 1 && sa == 0) {
                g_SendMessageW(sheet, G_PSM_CHANGED, (WPARAM)(uintptr_t)hwnd, 0);
                g_PostMessageW(sheet, G_PSM_PRESSBUTTON, G_PSBTN_APPLYNOW, 0);
            } else if (g_st.mode == 1 && sa == 1) {
                g_PostMessageW(sheet, G_WM_COMMAND, G_IDOK, 0);
            } else if (g_st.mode == 2 && sa == 0) {
                g_PostMessageW(sheet, G_WM_COMMAND, G_IDCANCEL, 0);
            } else if (g_st.mode == 3 && sa == 0) {
                g_PostMessageW(sheet, G_WM_CLOSE, 0, 0);
            } else if (g_st.mode == 4 && sa == 0) {
                g_SendMessageW(sheet, G_PSM_RESTARTWINDOWS, 0, 0);
                g_PostMessageW(sheet, G_WM_COMMAND, G_IDOK, 0);
            } else if (g_st.mode == 6 && sa == 0) {
                // Nested modal PropertySheetW reentrancy check.
                V1_PSP_W ipsp;
                memset(&ipsp, 0, sizeof(ipsp));
                ipsp.dwSize = (DWORD)sizeof(ipsp);
                ipsp.dwFlags = G_PSP_DLGINDIRECT;
                ipsp.pszTemplate = (uintptr_t)g_inner_tmpl;
                ipsp.pfnDlgProc = (uintptr_t)(void *)&guest_inner_dlg_proc;
                ipsp.lParam = 0x2222;
                uintptr_t h_in = g_CreatePSPW(&ipsp);
                if (h_in != 0u) {
                    uintptr_t in_arr[1] = { h_in };
                    PSH_V1_W ipsh;
                    memset(&ipsh, 0, sizeof(ipsh));
                    ipsh.dwSize = (DWORD)sizeof(ipsh);
                    ipsh.dwFlags = G_PSH_PROPTITLE | G_PSH_NOAPPLYNOW;
                    ipsh.hwndParent = sheet;
                    ipsh.pszCaption = (uintptr_t)L"Inner";
                    ipsh.nPages = 1u;
                    ipsh.phpage = in_arr;
                    g_st.inner_ret = g_PropertySheetW(&ipsh);
                    if (g_DestroyPSP(h_in) != FALSE) {
                        g_st.inner_ret = -99;
                    }
                }
                g_PostMessageW(sheet, G_WM_COMMAND, G_IDOK, 0);
            } else if (g_st.mode >= 10 && sa == 0) {
                g_PostMessageW(sheet, G_WM_COMMAND, G_IDOK, 0);
            }
            return TRUE;
        }
        if (n->hdr.code == G_PSN_KILLACTIVE) {
            int k = g_st.kill_count++;
            record_ev(EV_KILLACTIVE);
            if (g_st.mode == 1 && k == 1) {
                g_SetWindowLongPtrW(hwnd, G_DWLP_MSGRESULT, 1);
                g_PostMessageW(sheet, G_WM_COMMAND, G_IDOK, 0);
                return TRUE;
            }
            return FALSE;
        }
        if (n->hdr.code == G_PSN_APPLY) {
            int a = g_st.apply_count++;
            record_ev(n->lParam ? EV_APPLY_1 : EV_APPLY_0);
            if (g_st.mode == 1 && n->lParam == 1 && a == 1) {
                // Reentrant WM_COMMAND during busy PSN_APPLY defers cleanly into OK #3.
                g_SendMessageW(sheet, G_WM_COMMAND, G_IDOK, 0);
                g_SetWindowLongPtrW(hwnd, G_DWLP_MSGRESULT, G_PSNRET_INVALID);
                return TRUE;
            }
            g_SetWindowLongPtrW(hwnd, G_DWLP_MSGRESULT, G_PSNRET_NOERROR);
            return TRUE;
        }
        if (n->hdr.code == G_PSN_QUERYCANCEL) {
            int q = g_st.querycancel_count++;
            record_ev(EV_QUERYCANCEL);
            if (g_st.mode == 2 && q == 0) {
                g_SetWindowLongPtrW(hwnd, G_DWLP_MSGRESULT, 1);
                g_PostMessageW(sheet, G_PSM_PRESSBUTTON, G_PSBTN_CANCEL, 0);
                return TRUE;
            }
            return FALSE;
        }
        if (n->hdr.code == G_PSN_RESET) {
            record_ev(n->lParam ? EV_RESET_1 : EV_RESET_0);
            return TRUE;
        }
    }
    return FALSE;
}

static uintptr_t create_ext_page(HINSTANCE hinst, uintptr_t title_or_id, int with_cb) {
    WCHAR stack_title[64];
    uintptr_t title_field = title_or_id;
    if (title_or_id > 0xFFFFu) {
        wcsncpy(stack_title, (LPCWSTR)title_or_id, 63);
        stack_title[63] = 0;
        title_field = (uintptr_t)stack_title;
    }

    EXT_PSP_W psp;
    memset(&psp, 0, sizeof(psp));
    psp.dwSize = (DWORD)sizeof(psp);
    psp.dwFlags = G_PSP_DLGINDIRECT | G_PSP_USETITLE | (with_cb ? G_PSP_USECALLBACK : 0u);
    psp.hInstance = hinst;
    psp.pszTemplate = (uintptr_t)g_page_tmpl;
    psp.pszTitle = title_field;
    psp.pfnDlgProc = (uintptr_t)(void *)&guest_page_dlg_proc;
    psp.lParam = 0x13572468;
    psp.pfnCallback = with_cb ? (uintptr_t)(void *)&guest_page_cb : 0u;
    psp.customTag = 0xCAFE288012345678ULL;

    uintptr_t h = g_CreatePSPW(&psp);
    // Clobber stack title buffer immediately to verify CreatePropertySheetPageW snapshotted it.
    if (title_or_id > 0xFFFFu) {
        for (size_t i = 0; i < 63; i++) {
            stack_title[i] = L'Z';
        }
    }
    return h;
}

static int CALLBACK guest_ansi_sheet_cb(HWND hwnd, UINT msg, LPARAM lparam) {
    if (msg == G_PSCB_PRECREATE) {
        if (lparam != 0) {
            record_ev(EV_PSCB_PRECREATE);
        }
        if (g_st.revoke_page != NULL) {
            DWORD old_prot = 0u;
            VirtualProtect(g_st.revoke_page, GUARD_STRIDE, PAGE_READWRITE, &old_prot);
            g_st.revoke_page = NULL;
        }
    } else if (msg == G_PSCB_INITIALIZED) {
        if (hwnd != NULL) {
            g_st.sheet_is_unicode = g_IsWindowUnicode(hwnd) ? 1 : 0;
            g_GetWindowTextA(hwnd, g_st.sheet_caption_a, 128);
            record_ev(EV_PSCB_INITIALIZED);
        }
    }
    return 0;
}

static INT_PTR CALLBACK guest_ansi_inner_dlg_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    (void)wp;
    if (msg == G_WM_INITDIALOG) {
        const V1_PSP_W *psp = (const V1_PSP_W *)(uintptr_t)lp;
        if (psp && psp->lParam == 0x3333 && !g_IsWindowUnicode(hwnd)) {
            record_ev(EV_INNER_INIT);
        }
        return TRUE;
    }
    if (msg == G_WM_NOTIFY) {
        const G_PSHNOTIFY *n = (const G_PSHNOTIFY *)(uintptr_t)lp;
        if (n->hdr.code == G_PSN_SETACTIVE) {
            g_PostMessageA(n->hdr.hwndFrom, G_PSM_PRESSBUTTON, G_PSBTN_OK, 0);
            return TRUE;
        }
        if (n->hdr.code == G_PSN_APPLY) {
            if (n->lParam == 1) {
                record_ev(EV_INNER_APPLY);
            }
            return TRUE;
        }
    }
    return FALSE;
}

static INT_PTR CALLBACK guest_ansi_page_dlg_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    (void)wp;
    if (msg == G_WM_INITDIALOG) {
        const EXT_PSP_W *ext = (const EXT_PSP_W *)(uintptr_t)lp;
        if (ext && ext->lParam == 0x24681357 && ext->customTag == 0xCAFE288012345678ULL) {
            g_st.page_is_unicode = g_IsWindowUnicode(hwnd) ? 1 : 0;
            if ((ext->dwFlags & G_PSP_USETITLE) && ext->pszTitle > 0xFFFFu) {
                strncpy(g_st.init_psp_title_a, (LPCSTR)ext->pszTitle, 127);
                g_st.init_psp_title_a[127] = 0;
            }
            if ((ext->dwFlags & G_PSP_DLGINDIRECT) == 0u && ext->pszTemplate > 0xFFFFu) {
                strncpy(g_st.init_psp_tmpl_a, (LPCSTR)ext->pszTemplate, 127);
                g_st.init_psp_tmpl_a[127] = 0;
            }
            HWND sheet = g_GetParent(hwnd);
            g_st.sheet_is_unicode = g_IsWindowUnicode(sheet) ? 1 : 0;
            g_GetWindowTextA(sheet, g_st.init_caption_a, 128);
            g_st.had_child_ctrl = (g_GetDlgItem(hwnd, 1001) != NULL) ? 1 : 0;

            HWND tab = (HWND)(uintptr_t)g_SendMessageA(sheet, G_PSM_GETTABCONTROL, 0, 0);
            if (tab) {
                g_st.tab_count = (int)g_SendMessageA(tab, G_TCM_GETITEMCOUNT, 0, 0);
                g_st.tab_cursel = (int)g_SendMessageA(tab, G_TCM_GETCURSEL, 0, 0);
                G_TCITEMA tcia;
                memset(&tcia, 0, sizeof(tcia));
                tcia.mask = G_TCIF_TEXT;
                tcia.pszText = g_st.tab_text_a;
                tcia.cchTextMax = 128;
                g_SendMessageA(tab, G_TCM_GETITEMA, 0, (LPARAM)(uintptr_t)&tcia);

                G_TCITEMW tciw;
                memset(&tciw, 0, sizeof(tciw));
                tciw.mask = G_TCIF_TEXT;
                tciw.pszText = g_st.tab_text;
                tciw.cchTextMax = 128;
                g_SendMessageW(tab, G_TCM_GETITEMW, 0, (LPARAM)(uintptr_t)&tciw);
            }
            if (g_st.mode == 1) {
                static const char kUpdated[] = "AnsiUpdated";
                if (g_SendMessageA(sheet, G_PSM_SETTITLEA, G_PSH_PROPTITLE, (LPARAM)(uintptr_t)kUpdated) == 1) {
                    g_GetWindowTextA(sheet, g_st.updated_caption_a, 128);
                }
            }
            record_ev(EV_PAGE_INIT);
        }
        return TRUE;
    }
    if (msg == G_WM_DESTROY) {
        g_st.saw_destroy = 1;
        record_ev(EV_PAGE_DESTROY);
        return FALSE;
    }
    if (msg == G_WM_NOTIFY) {
        const G_PSHNOTIFY *n = (const G_PSHNOTIFY *)(uintptr_t)lp;
        HWND sheet = n->hdr.hwndFrom;
        if (n->hdr.code == G_PSN_SETACTIVE) {
            int sa = g_st.setactive_count++;
            record_ev(EV_SETACTIVE);
            HWND cur = (HWND)(uintptr_t)g_SendMessageA(sheet, G_PSM_GETCURRENTPAGEHWND, 0, 0);
            LRESULT idx = g_SendMessageA(sheet, G_PSM_HWNDTOINDEX, (WPARAM)(uintptr_t)hwnd, 0);
            HWND by_idx = (HWND)(uintptr_t)g_SendMessageA(sheet, G_PSM_INDEXTOHWND, 0, 0);
            if (cur != hwnd || idx != 0 || by_idx != hwnd) {
                return FALSE;
            }
            if (g_st.mode == 1 && sa == 0) {
                g_SendMessageA(sheet, G_PSM_CHANGED, (WPARAM)(uintptr_t)hwnd, 0);
                g_PostMessageA(sheet, G_PSM_PRESSBUTTON, G_PSBTN_APPLYNOW, 0);
            } else if (g_st.mode == 1 && sa == 1) {
                g_PostMessageA(sheet, G_WM_COMMAND, G_IDOK, 0);
            } else if (g_st.mode == 2 && sa == 0) {
                g_PostMessageA(sheet, G_WM_COMMAND, G_IDCANCEL, 0);
            } else if (g_st.mode == 3 && sa == 0) {
                g_PostMessageA(sheet, G_WM_CLOSE, 0, 0);
            } else if (g_st.mode == 4 && sa == 0) {
                g_SendMessageA(sheet, G_PSM_RESTARTWINDOWS, 0, 0);
                g_PostMessageA(sheet, G_WM_COMMAND, G_IDOK, 0);
            } else if (g_st.mode == 6 && sa == 0) {
                V1_PSP_W ipsp;
                memset(&ipsp, 0, sizeof(ipsp));
                ipsp.dwSize = (DWORD)sizeof(ipsp);
                ipsp.dwFlags = G_PSP_DLGINDIRECT;
                ipsp.pszTemplate = (uintptr_t)g_inner_tmpl;
                ipsp.pfnDlgProc = (uintptr_t)(void *)&guest_ansi_inner_dlg_proc;
                ipsp.lParam = 0x3333;
                uintptr_t h_in = g_CreatePSPA(&ipsp);
                if (h_in != 0u) {
                    uintptr_t in_arr[1] = { h_in };
                    PSH_V1_W ipsh;
                    memset(&ipsh, 0, sizeof(ipsh));
                    ipsh.dwSize = (DWORD)sizeof(ipsh);
                    ipsh.dwFlags = G_PSH_PROPTITLE | G_PSH_NOAPPLYNOW;
                    ipsh.hwndParent = sheet;
                    ipsh.pszCaption = (uintptr_t)"InnerA";
                    ipsh.nPages = 1u;
                    ipsh.phpage = in_arr;
                    g_st.inner_ret = g_PropertySheetA(&ipsh);
                    if (g_DestroyPSP(h_in) != FALSE) {
                        g_st.inner_ret = -99;
                    }
                }
                g_PostMessageA(sheet, G_WM_COMMAND, G_IDOK, 0);
            } else if (g_st.mode >= 10 && sa == 0) {
                g_PostMessageA(sheet, G_WM_COMMAND, G_IDOK, 0);
            }
            return TRUE;
        }
        if (n->hdr.code == G_PSN_KILLACTIVE) {
            int k = g_st.kill_count++;
            record_ev(EV_KILLACTIVE);
            if (g_st.mode == 1 && k == 1) {
                g_SetWindowLongPtrA(hwnd, G_DWLP_MSGRESULT, 1);
                g_PostMessageA(sheet, G_WM_COMMAND, G_IDOK, 0);
                return TRUE;
            }
            return FALSE;
        }
        if (n->hdr.code == G_PSN_APPLY) {
            int a = g_st.apply_count++;
            record_ev(n->lParam ? EV_APPLY_1 : EV_APPLY_0);
            if (g_st.mode == 1 && n->lParam == 1 && a == 1) {
                g_SendMessageA(sheet, G_WM_COMMAND, G_IDOK, 0);
                g_SetWindowLongPtrA(hwnd, G_DWLP_MSGRESULT, G_PSNRET_INVALID);
                return TRUE;
            }
            g_SetWindowLongPtrA(hwnd, G_DWLP_MSGRESULT, G_PSNRET_NOERROR);
            return TRUE;
        }
        if (n->hdr.code == G_PSN_QUERYCANCEL) {
            int q = g_st.querycancel_count++;
            record_ev(EV_QUERYCANCEL);
            if (g_st.mode == 2 && q == 0) {
                g_SetWindowLongPtrA(hwnd, G_DWLP_MSGRESULT, 1);
                g_PostMessageA(sheet, G_PSM_PRESSBUTTON, G_PSBTN_CANCEL, 0);
                return TRUE;
            }
            return FALSE;
        }
        if (n->hdr.code == G_PSN_RESET) {
            record_ev(n->lParam ? EV_RESET_1 : EV_RESET_0);
            return TRUE;
        }
    }
    return FALSE;
}

static uintptr_t create_ext_ansi_page(
    HINSTANCE hinst,
    uintptr_t tmpl_or_id,
    int is_indirect,
    uintptr_t title_or_id,
    int use_title,
    int with_cb
) {
    char stack_title[64];
    uintptr_t title_field = title_or_id;
    if (use_title && title_or_id > 0xFFFFu) {
        strncpy(stack_title, (LPCSTR)title_or_id, 63);
        stack_title[63] = 0;
        title_field = (uintptr_t)stack_title;
    }

    char stack_tmpl[64];
    uintptr_t tmpl_field = tmpl_or_id;
    if (!is_indirect && tmpl_or_id > 0xFFFFu) {
        strncpy(stack_tmpl, (LPCSTR)tmpl_or_id, 63);
        stack_tmpl[63] = 0;
        tmpl_field = (uintptr_t)stack_tmpl;
    }

    EXT_PSP_W psp;
    memset(&psp, 0, sizeof(psp));
    psp.dwSize = (DWORD)sizeof(psp);
    psp.dwFlags = (is_indirect ? G_PSP_DLGINDIRECT : 0u)
        | (use_title ? G_PSP_USETITLE : 0u)
        | (with_cb ? G_PSP_USECALLBACK : 0u);
    psp.hInstance = hinst;
    psp.pszTemplate = tmpl_field;
    psp.pszTitle = title_field;
    psp.pfnDlgProc = (uintptr_t)(void *)&guest_ansi_page_dlg_proc;
    psp.lParam = 0x24681357;
    psp.pfnCallback = with_cb ? (uintptr_t)(void *)&guest_page_cb : 0u;
    psp.customTag = 0xCAFE288012345678ULL;

    BYTE odd_psp[sizeof(psp) + 4];
    memset(odd_psp, 0x66u, sizeof(odd_psp));
    memcpy(odd_psp + 1, &psp, sizeof(psp));

    uintptr_t h = g_CreatePSPA(odd_psp + 1);
    if (use_title && title_or_id > 0xFFFFu) {
        memset(stack_title, 'Z', 63);
    }
    if (!is_indirect && tmpl_or_id > 0xFFFFu) {
        memset(stack_tmpl, 'Q', 63);
    }
    return h;
}

// ---------------------------------------------------------------------------
// Synthetic guest inetcpl.cpl PE32+ with .text, .rdata, and .rsrc (RT_STRING 0x11a/0x11b)
// ---------------------------------------------------------------------------

static int       g_cpl_mode = 0; // 0=default ZoneConfigureW, 1=use CPL RT_STRING 0x11a, 2=textual caption
static uintptr_t g_cpl_last_hpage = 0u;
static int       g_cpl_add_ok = 0;

static BOOL WINAPI fake_inetcpl_dllmain(HINSTANCE hinst, DWORD reason, LPVOID reserved) {
    (void)hinst;
    (void)reason;
    (void)reserved;
    return TRUE;
}

static HRESULT WINAPI fake_add_internet_prop_sheets_ex(
    fn_AddPage pfn_add,
    LPARAM lparam,
    void *arg3,
    void *arg4,
    const G_IEPROPSHEETINFO *iepsi
) {
    (void)arg3;
    (void)arg4;
    (void)iepsi;
    HMODULE cpl = GetModuleHandleW(L"inetcpl.cpl");
    PSH_V2_W *psh = (PSH_V2_W *)(uintptr_t)lparam;
    uintptr_t hpage = 0u;
    if (g_cpl_mode == 1) {
        // Use valid RT_STRING resource 0x11a from inetcpl.cpl and RT_STRING 0x11b for page tab.
        WCHAR probe[32];
        if (g_LoadStringW((HINSTANCE)cpl, G_IDS_ZONE_CAPTION, probe, 32) <= 0) {
            return E_FAIL;
        }
        if (psh) {
            psh->hInstance = (HINSTANCE)cpl;
        }
        hpage = create_ext_page((HINSTANCE)cpl, G_IDS_ZONE_TAB, 1);
    } else if (g_cpl_mode == 2) {
        if (psh) {
            psh->pszCaption = (uintptr_t)L"Custom Zones";
        }
        hpage = create_ext_page(NULL, (uintptr_t)L"Custom Tab", 1);
    } else {
        // Leave ZoneConfigureW's PSH untouched (hInstance = builtin shlwapi, pszCaption = 0x11a).
        hpage = create_ext_page(NULL, (uintptr_t)L"Zone Tab", 1);
    }
    g_cpl_last_hpage = hpage;
    g_st.tracked_hpage = hpage;
    g_cpl_add_ok = (pfn_add && hpage && pfn_add(hpage, lparam)) ? 1 : 0;
    return S_OK;
}

static void put_u16(BYTE *p, uint16_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
}

static void put_u32(BYTE *p, uint32_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
    p[2] = (BYTE)((v >> 16) & 0xFFu);
    p[3] = (BYTE)((v >> 24) & 0xFFu);
}

static void put_u64(BYTE *p, uint64_t v) {
    put_u32(p, (uint32_t)(v & 0xFFFFFFFFu));
    put_u32(p + 4, (uint32_t)(v >> 32));
}

static void emit_tail_jump(BYTE *dst, uint64_t target) {
    dst[0] = 0x48u;
    dst[1] = 0xB8u;
    put_u64(dst + 2, target);
    dst[10] = 0xFFu;
    dst[11] = 0xE0u;
}

static int write_inetcpl_with_rsrc(LPCWSTR path) {
    BYTE *img = (BYTE *)VirtualAlloc(NULL, 0x4000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!img) {
        return 0;
    }
    memset(img, 0, 0x4000u);

    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3Cu, 0x80u);

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84u, 0x8664u); // AMD64
    put_u16(img + 0x86u, 3u);      // .text, .rdata, .rsrc
    put_u32(img + 0x88u, 0x67002880u);
    put_u16(img + 0x94u, 0xF0u);   // SizeOfOptionalHeader
    put_u16(img + 0x96u, 0x2022u); // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE | DLL

    const size_t opt = 0x98u;
    put_u16(img + opt, 0x020Bu);          // PE32+
    put_u32(img + opt + 16u, 0x1000u);    // AddressOfEntryPoint
    put_u32(img + opt + 20u, 0x1000u);    // BaseOfCode
    put_u64(img + opt + 24u, 0x182200000ULL);
    put_u32(img + opt + 32u, 0x1000u);    // SectionAlignment
    put_u32(img + opt + 36u, 0x1000u);    // FileAlignment
    put_u16(img + opt + 40u, 6u);
    put_u16(img + opt + 48u, 6u);
    put_u32(img + opt + 56u, 0x4000u);    // SizeOfImage
    put_u32(img + opt + 60u, 0x400u);     // SizeOfHeaders
    put_u16(img + opt + 68u, 3u);         // CUI
    put_u16(img + opt + 70u, 0x0160u);    // DYNAMIC_BASE | NX_COMPAT | HIGH_ENTROPY_VA
    put_u32(img + opt + 108u, 16u);       // NumberOfRvaAndSizes
    // DataDirectory[0]: Export Directory @ 0x2000
    put_u32(img + opt + 112u, 0x2000u);
    put_u32(img + opt + 116u, 0xA0u);
    // DataDirectory[2]: Resource Directory @ 0x3000
    put_u32(img + opt + 128u, 0x3000u);
    put_u32(img + opt + 132u, 0x200u);

    const size_t sec0 = opt + 0xF0u;
    memcpy(img + sec0, ".text", 5);
    put_u32(img + sec0 + 8u, 0x1000u);
    put_u32(img + sec0 + 12u, 0x1000u);
    put_u32(img + sec0 + 16u, 0x1000u);
    put_u32(img + sec0 + 20u, 0x1000u);
    put_u32(img + sec0 + 36u, 0x60000020u);

    const size_t sec1 = sec0 + 40u;
    memcpy(img + sec1, ".rdata", 6);
    put_u32(img + sec1 + 8u, 0x1000u);
    put_u32(img + sec1 + 12u, 0x2000u);
    put_u32(img + sec1 + 16u, 0x1000u);
    put_u32(img + sec1 + 20u, 0x2000u);
    put_u32(img + sec1 + 36u, 0x40000040u);

    const size_t sec2 = sec1 + 40u;
    memcpy(img + sec2, ".rsrc", 5);
    put_u32(img + sec2 + 8u, 0x1000u);
    put_u32(img + sec2 + 12u, 0x3000u);
    put_u32(img + sec2 + 16u, 0x1000u);
    put_u32(img + sec2 + 20u, 0x3000u);
    put_u32(img + sec2 + 36u, 0x40000040u);

    emit_tail_jump(img + 0x1000u, (uint64_t)(uintptr_t)&fake_inetcpl_dllmain);
    emit_tail_jump(img + 0x1020u, (uint64_t)(uintptr_t)&fake_add_internet_prop_sheets_ex);

    // Export Directory @ 0x2000
    put_u32(img + 0x2000u + 12u, 0x2060u);
    put_u32(img + 0x2000u + 16u, 1u);
    put_u32(img + 0x2000u + 20u, 1u);
    put_u32(img + 0x2000u + 24u, 1u);
    put_u32(img + 0x2000u + 28u, 0x2040u);
    put_u32(img + 0x2000u + 32u, 0x2048u);
    put_u32(img + 0x2000u + 36u, 0x2050u);
    put_u32(img + 0x2040u, 0x1020u);
    put_u32(img + 0x2048u, 0x2080u);
    put_u16(img + 0x2050u, 0u);
    memcpy(img + 0x2060u, "inetcpl.cpl", 12);
    memcpy(img + 0x2080u, "AddInternetPropertySheetsEx", 28);

    // Resource Directory @ 0x3000: Type=6 (RT_STRING) -> Name=0x12 ((0x11a>>4)+1) -> Lang=0x0409
    BYTE *r = img + 0x3000u;
    put_u16(r + 0x00u + 14u, 1u);
    put_u32(r + 0x10u, 6u);
    put_u32(r + 0x14u, 0x80000018u);

    put_u16(r + 0x18u + 14u, 1u);
    put_u32(r + 0x28u, 0x12u);
    put_u32(r + 0x2Cu, 0x80000030u);

    put_u16(r + 0x30u + 14u, 1u);
    put_u32(r + 0x40u, 0x0409u);
    put_u32(r + 0x44u, 0x00000048u);

    // RT_STRING block 0x12 payload @ 0x3060: indices 0..9 empty, 10=0x11a, 11=0x11b, 12..15 empty.
    static const WCHAR kCapRes[] = L"Zone Resource";
    static const WCHAR kTabRes[] = L"Zone TabRes";
    size_t off = 0x60u;
    for (int i = 0; i < 10; i++) {
        put_u16(r + off, 0u);
        off += 2u;
    }
    uint16_t cap_len = (uint16_t)wcslen(kCapRes);
    put_u16(r + off, cap_len);
    off += 2u;
    for (uint16_t i = 0; i < cap_len; i++) {
        put_u16(r + off, (uint16_t)kCapRes[i]);
        off += 2u;
    }
    uint16_t tab_len = (uint16_t)wcslen(kTabRes);
    put_u16(r + off, tab_len);
    off += 2u;
    for (uint16_t i = 0; i < tab_len; i++) {
        put_u16(r + off, (uint16_t)kTabRes[i]);
        off += 2u;
    }
    for (int i = 0; i < 4; i++) {
        put_u16(r + off, 0u);
        off += 2u;
    }
    DWORD payload_bytes = (DWORD)(off - 0x60u);

    // IMAGE_RESOURCE_DATA_ENTRY @ 0x48
    put_u32(r + 0x48u, 0x3060u);
    put_u32(r + 0x4Cu, payload_bytes);

    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    int ok = 0;
    if (h != INVALID_HANDLE_VALUE) {
        DWORD written = 0;
        ok = WriteFile(h, img, 0x4000u, &written, NULL) && written == 0x4000u;
        CloseHandle(h);
    }
    VirtualFree(img, 0, MEM_RELEASE);
    return ok;
}

// Synthetic PE32+ DLL with RT_DIALOG ("ANSI_PAGE_DLG" and ID 201) and RT_STRING (0x11a/0x11b).
static int write_ansi_res_dll(LPCWSTR path) {
    BYTE *img = (BYTE *)VirtualAlloc(NULL, 0x3000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!img) {
        return 0;
    }
    memset(img, 0, 0x3000u);

    img[0] = 'M';
    img[1] = 'Z';
    put_u32(img + 0x3Cu, 0x80u);

    img[0x80] = 'P';
    img[0x81] = 'E';
    put_u16(img + 0x84u, 0x8664u); // AMD64
    put_u16(img + 0x86u, 2u);      // .text, .rsrc
    put_u32(img + 0x88u, 0x67002881u);
    put_u16(img + 0x94u, 0xF0u);   // SizeOfOptionalHeader
    put_u16(img + 0x96u, 0x2022u); // EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE | DLL

    const size_t opt = 0x98u;
    put_u16(img + opt, 0x020Bu);          // PE32+
    put_u32(img + opt + 16u, 0x1000u);    // AddressOfEntryPoint
    put_u32(img + opt + 20u, 0x1000u);    // BaseOfCode
    put_u64(img + opt + 24u, 0x182300000ULL);
    put_u32(img + opt + 32u, 0x1000u);    // SectionAlignment
    put_u32(img + opt + 36u, 0x1000u);    // FileAlignment
    put_u16(img + opt + 40u, 6u);
    put_u16(img + opt + 48u, 6u);
    put_u32(img + opt + 56u, 0x3000u);    // SizeOfImage
    put_u32(img + opt + 60u, 0x400u);     // SizeOfHeaders
    put_u16(img + opt + 68u, 3u);         // CUI
    put_u16(img + opt + 70u, 0x0160u);
    put_u32(img + opt + 108u, 16u);
    // DataDirectory[2]: Resource Directory @ 0x2000
    put_u32(img + opt + 128u, 0x2000u);
    put_u32(img + opt + 132u, 0x500u);

    const size_t sec0 = opt + 0xF0u;
    memcpy(img + sec0, ".text", 5);
    put_u32(img + sec0 + 8u, 0x1000u);
    put_u32(img + sec0 + 12u, 0x1000u);
    put_u32(img + sec0 + 16u, 0x1000u);
    put_u32(img + sec0 + 20u, 0x1000u);
    put_u32(img + sec0 + 36u, 0x60000020u);

    const size_t sec1 = sec0 + 40u;
    memcpy(img + sec1, ".rsrc", 5);
    put_u32(img + sec1 + 8u, 0x1000u);
    put_u32(img + sec1 + 12u, 0x2000u);
    put_u32(img + sec1 + 16u, 0x1000u);
    put_u32(img + sec1 + 20u, 0x2000u);
    put_u32(img + sec1 + 36u, 0x40000040u);

    emit_tail_jump(img + 0x1000u, (uint64_t)(uintptr_t)&fake_inetcpl_dllmain);

    BYTE *r = img + 0x2000u;
    // Root dir @ 0x00: 0 named, 2 IDs (5=RT_DIALOG -> 0x20, 6=RT_STRING -> 0x40)
    put_u16(r + 0x00u + 14u, 2u);
    put_u32(r + 0x10u, 5u);
    put_u32(r + 0x14u, 0x80000020u);
    put_u32(r + 0x18u, 6u);
    put_u32(r + 0x1Cu, 0x80000040u);

    // RT_DIALOG Name dir @ 0x20: 1 named ("ANSI_PAGE_DLG" @ 0x100 -> 0x58), 1 ID (201 -> 0x70)
    put_u16(r + 0x20u + 12u, 1u);
    put_u16(r + 0x20u + 14u, 1u);
    put_u32(r + 0x30u, 0x80000100u);
    put_u32(r + 0x34u, 0x80000058u);
    put_u32(r + 0x38u, 201u);
    put_u32(r + 0x3Cu, 0x80000070u);

    // RT_STRING Name dir @ 0x40: 1 ID (0x12 -> 0x88)
    put_u16(r + 0x40u + 14u, 1u);
    put_u32(r + 0x50u, 0x12u);
    put_u32(r + 0x54u, 0x80000088u);

    // Lang dir @ 0x58 ("ANSI_PAGE_DLG" -> DATA_ENTRY @ 0xA0)
    put_u16(r + 0x58u + 14u, 1u);
    put_u32(r + 0x68u, 0x0409u);
    put_u32(r + 0x6Cu, 0x000000A0u);

    // Lang dir @ 0x70 (ID 201 -> DATA_ENTRY @ 0xB0)
    put_u16(r + 0x70u + 14u, 1u);
    put_u32(r + 0x80u, 0x0409u);
    put_u32(r + 0x84u, 0x000000B0u);

    // Lang dir @ 0x88 (RT_STRING 0x12 -> DATA_ENTRY @ 0xC0)
    put_u16(r + 0x88u + 14u, 1u);
    put_u32(r + 0x98u, 0x0409u);
    put_u32(r + 0x9Cu, 0x000000C0u);

    // Resource name string @ 0x100: "ANSI_PAGE_DLG"
    static const WCHAR kDlgName[] = L"ANSI_PAGE_DLG";
    uint16_t name_len = (uint16_t)wcslen(kDlgName);
    put_u16(r + 0x100u, name_len);
    for (uint16_t i = 0; i < name_len; i++) {
        put_u16(r + 0x102u + (size_t)i * 2u, (uint16_t)kDlgName[i]);
    }

    // RT_DIALOG payloads @ 0x200 (RVA 0x2200) and @ 0x300 (RVA 0x2300)
    uint16_t dlg_named[128];
    size_t nw = build_page_template(dlg_named, L"Named Rsrc Tab");
    memcpy(r + 0x200u, dlg_named, nw * 2u);
    put_u32(r + 0xA0u, 0x2200u);
    put_u32(r + 0xA4u, (DWORD)(nw * 2u));

    uint16_t dlg_id[128];
    size_t iw = build_page_template(dlg_id, L"Id Rsrc Tab");
    memcpy(r + 0x300u, dlg_id, iw * 2u);
    put_u32(r + 0xB0u, 0x2300u);
    put_u32(r + 0xB4u, (DWORD)(iw * 2u));

    // RT_STRING block 0x12 @ 0x400 (RVA 0x2400): 0x11a + 0x11b
    static const WCHAR kAnsiCapRes[] = L"Ansi Rsrc Cap";
    static const WCHAR kAnsiTabRes[] = L"Ansi Rsrc Tab";
    size_t off = 0x400u;
    for (int i = 0; i < 10; i++) {
        put_u16(r + off, 0u);
        off += 2u;
    }
    uint16_t cap_len = (uint16_t)wcslen(kAnsiCapRes);
    put_u16(r + off, cap_len);
    off += 2u;
    for (uint16_t i = 0; i < cap_len; i++) {
        put_u16(r + off, (uint16_t)kAnsiCapRes[i]);
        off += 2u;
    }
    uint16_t tab_len = (uint16_t)wcslen(kAnsiTabRes);
    put_u16(r + off, tab_len);
    off += 2u;
    for (uint16_t i = 0; i < tab_len; i++) {
        put_u16(r + off, (uint16_t)kAnsiTabRes[i]);
        off += 2u;
    }
    for (int i = 0; i < 4; i++) {
        put_u16(r + off, 0u);
        off += 2u;
    }
    put_u32(r + 0xC0u, 0x2400u);
    put_u32(r + 0xC4u, (DWORD)(off - 0x400u));

    HANDLE h = CreateFileW(
        path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL
    );
    int ok = 0;
    if (h != INVALID_HANDLE_VALUE) {
        DWORD written = 0;
        ok = WriteFile(h, img, 0x3000u, &written, NULL) && written == 0x3000u;
        CloseHandle(h);
    }
    VirtualFree(img, 0, MEM_RELEASE);
    return ok;
}

int main(void) {
    HMODULE comctl = LoadLibraryW(L"comctl32.dll");
    HMODULE comctl6 = LoadLibraryW(L"comctl32_v6.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    HMODULE shlwapi = LoadLibraryW(L"shlwapi.dll");
    CHECK(comctl && comctl6 && user32 && shlwapi);
    CHECK(is_port_builtin(comctl) && is_port_builtin(comctl6));

    g_CreatePSPW = (fn_CreatePSP)(void *)GetProcAddress(comctl6, "CreatePropertySheetPageW");
    g_CreatePSPA = (fn_CreatePSP)(void *)GetProcAddress(comctl6, "CreatePropertySheetPageA");
    g_DestroyPSP = (fn_DestroyPSP)(void *)GetProcAddress(comctl6, "DestroyPropertySheetPage");
    g_PropertySheetW = (fn_PropertySheet)(void *)GetProcAddress(comctl6, "PropertySheetW");
    g_PropertySheetA = (fn_PropertySheet)(void *)GetProcAddress(comctl6, "PropertySheetA");
    fn_PropertySheet p_comctl_sheet_w =
        (fn_PropertySheet)(void *)GetProcAddress(comctl, "PropertySheetW");
    fn_PropertySheet p_comctl_sheet_a =
        (fn_PropertySheet)(void *)GetProcAddress(comctl, "PropertySheetA");
    fn_PropertySheet p_comctl_sheet_alias =
        (fn_PropertySheet)(void *)GetProcAddress(comctl, "PropertySheet");
    fn_PropertySheet p_comctl6_sheet_alias =
        (fn_PropertySheet)(void *)GetProcAddress(comctl6, "PropertySheet");
    fn_ZoneConfigureW p_zone_configure_w =
        (fn_ZoneConfigureW)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(383));

    g_GetParent = (fn_GetParent)(void *)GetProcAddress(user32, "GetParent");
    g_GetDlgItem = (fn_GetDlgItem)(void *)GetProcAddress(user32, "GetDlgItem");
    g_GetWindowTextW = (fn_GetWindowTextW)(void *)GetProcAddress(user32, "GetWindowTextW");
    g_GetWindowTextA = (fn_GetWindowTextA)(void *)GetProcAddress(user32, "GetWindowTextA");
    g_SendMessageW = (fn_SendMessageW)(void *)GetProcAddress(user32, "SendMessageW");
    g_SendMessageA = (fn_SendMessageA)(void *)GetProcAddress(user32, "SendMessageA");
    g_PostMessageW = (fn_PostMessageW)(void *)GetProcAddress(user32, "PostMessageW");
    g_PostMessageA = (fn_PostMessageA)(void *)GetProcAddress(user32, "PostMessageA");
    g_SetWindowLongPtrW = (fn_SetWindowLongPtrW)(void *)GetProcAddress(user32, "SetWindowLongPtrW");
    g_SetWindowLongPtrA = (fn_SetWindowLongPtrA)(void *)GetProcAddress(user32, "SetWindowLongPtrA");
    g_LoadStringW = (fn_LoadStringW)(void *)GetProcAddress(user32, "LoadStringW");
    g_IsWindowUnicode = (fn_IsWindowUnicode)(void *)GetProcAddress(user32, "IsWindowUnicode");

    CHECK(g_CreatePSPW && g_CreatePSPA && g_DestroyPSP);
    CHECK(g_PropertySheetW && g_PropertySheetA && p_comctl_sheet_w && p_zone_configure_w);
    CHECK(p_comctl_sheet_a && p_comctl_sheet_alias && p_comctl6_sheet_alias);
    CHECK(g_GetParent && g_GetDlgItem && g_GetWindowTextW && g_GetWindowTextA);
    CHECK(g_SendMessageW && g_SendMessageA && g_PostMessageW && g_PostMessageA);
    CHECK(g_SetWindowLongPtrW && g_SetWindowLongPtrA && g_LoadStringW && g_IsWindowUnicode);

    build_page_template(g_page_tmpl, L"Fallback Page");
    build_page_template(g_inner_tmpl, L"Inner Page");

    // 1. Happy-path OK + Apply + vetoes + reentrant WM_COMMAND + unaligned header/caption/phpage.
    reset_state(1);
    uintptr_t h1 = create_ext_page(NULL, (uintptr_t)L"Security Tab", 1);
    CHECK(h1 != 0u);
    g_st.tracked_hpage = h1;

    static const WCHAR kCap[] = L"Internet";
    BYTE odd_cap[sizeof(kCap) + 4];
    memset(odd_cap, 0x5Au, sizeof(odd_cap));
    memcpy(odd_cap + 1, kCap, sizeof(kCap));

    BYTE odd_pages[sizeof(uintptr_t) + 4];
    memset(odd_pages, 0xA5u, sizeof(odd_pages));
    memcpy(odd_pages + 1, &h1, sizeof(h1));

    PSH_V2_W psh2;
    memset(&psh2, 0, sizeof(psh2));
    psh2.dwSize = (DWORD)sizeof(psh2);
    psh2.dwFlags = G_PSH_PROPTITLE | G_PSH_USECALLBACK;
    psh2.pszCaption = (uintptr_t)(odd_cap + 1);
    psh2.nPages = 1u;
    psh2.phpage = (uintptr_t *)(void *)(odd_pages + 1);
    psh2.pfnCallback = (uintptr_t)(void *)&guest_sheet_cb;

    BYTE odd_psh[sizeof(psh2) + 4];
    memset(odd_psh, 0x33u, sizeof(odd_psh));
    memcpy(odd_psh + 1, &psh2, sizeof(psh2));

    intptr_t ret1 = p_comctl_sheet_w(odd_psh + 1);
    CHECK(ret1 == G_IDOK);
    CHECK(g_DestroyPSP(h1) == FALSE);
    CHECK(g_st.handle_consumed_in_cb == 1);
    CHECK(g_st.had_child_ctrl == 1);
    CHECK(g_st.destroy_before_release == 1);
    CHECK(g_st.tab_count == 1 && g_st.tab_cursel == 0);
    CHECK(wcscmp(g_st.sheet_caption, L"Properties for Internet") == 0);
    CHECK(wcscmp(g_st.init_caption, L"Properties for Internet") == 0);
    CHECK(wcscmp(g_st.init_psp_title, L"Security Tab") == 0);
    CHECK(wcscmp(g_st.tab_text, L"Security Tab") == 0);

    static const int kExpectedSeq1[] = {
        EV_PSCB_PRECREATE, EV_PSPCB_CREATE, EV_PSCB_INITIALIZED, EV_PAGE_INIT,
        EV_SETACTIVE, EV_KILLACTIVE, EV_APPLY_0, EV_SETACTIVE,
        EV_KILLACTIVE, EV_KILLACTIVE, EV_APPLY_1, EV_KILLACTIVE, EV_APPLY_1,
        EV_PAGE_DESTROY, EV_PSPCB_RELEASE
    };
    CHECK(g_st.seq_len == (int)(sizeof(kExpectedSeq1) / sizeof(kExpectedSeq1[0])));
    for (int i = 0; i < g_st.seq_len; i++) {
        CHECK(g_st.seq[i] == kExpectedSeq1[i]);
    }

    // 2. Cancel with PSN_QUERYCANCEL veto -> returns 0, PSN_RESET(0), handle consumed.
    reset_state(2);
    uintptr_t h2 = create_ext_page(NULL, (uintptr_t)L"Cancel Tab", 1);
    CHECK(h2 != 0u);
    g_st.tracked_hpage = h2;
    uintptr_t arr[1] = { h2 };
    PSH_V1_W psh1;
    memset(&psh1, 0, sizeof(psh1));
    psh1.dwSize = (DWORD)sizeof(psh1);
    psh1.nPages = 1u;
    psh1.phpage = arr;
    CHECK(g_PropertySheetW(&psh1) == 0);
    CHECK(g_DestroyPSP(h2) == FALSE);
    CHECK(g_st.querycancel_count == 2);
    CHECK(g_st.destroy_before_release == 1);
    CHECK(g_st.seq_len >= 6 && g_st.seq[g_st.seq_len - 1] == EV_PSPCB_RELEASE);
    int saw_reset0 = 0;
    for (int i = 0; i < g_st.seq_len; i++) {
        if (g_st.seq[i] == EV_RESET_0) saw_reset0 = 1;
    }
    CHECK(saw_reset0 == 1);

    // 3. WM_CLOSE -> PSN_RESET(1), returns 0.
    reset_state(3);
    uintptr_t h3 = create_ext_page(NULL, (uintptr_t)L"Close Tab", 0);
    CHECK(h3 != 0u);
    arr[0] = h3;
    CHECK(g_PropertySheetW(&psh1) == 0);
    CHECK(g_DestroyPSP(h3) == FALSE);
    int saw_reset1 = 0;
    for (int i = 0; i < g_st.seq_len; i++) {
        if (g_st.seq[i] == EV_RESET_1) saw_reset1 = 1;
    }
    CHECK(saw_reset1 == 1);

    // 4. PSM_RESTARTWINDOWS + OK -> returns ID_PSRESTARTWINDOWS (2).
    reset_state(4);
    uintptr_t h4 = create_ext_page(NULL, (uintptr_t)L"Restart Tab", 0);
    CHECK(h4 != 0u);
    arr[0] = h4;
    CHECK(g_PropertySheetW(&psh1) == G_ID_PSRESTARTWINDOWS);
    CHECK(g_DestroyPSP(h4) == FALSE);

    // 5. PSPCB_CREATE veto -> returns -1, skips WM_INITDIALOG, runs PSPCB_RELEASE, consumes handle.
    reset_state(5);
    uintptr_t h5 = create_ext_page(NULL, (uintptr_t)L"Veto Tab", 1);
    CHECK(h5 != 0u);
    g_st.tracked_hpage = h5;
    arr[0] = h5;
    CHECK(g_PropertySheetW(&psh1) == -1);
    CHECK(g_DestroyPSP(h5) == FALSE);
    CHECK(g_st.seq_len == 2 && g_st.seq[0] == EV_PSPCB_CREATE && g_st.seq[1] == EV_PSPCB_RELEASE);

    // 6. Nested modal PropertySheetW reentrancy.
    reset_state(6);
    uintptr_t h6 = create_ext_page(NULL, (uintptr_t)L"Outer Tab", 1);
    CHECK(h6 != 0u);
    g_st.tracked_hpage = h6;
    arr[0] = h6;
    CHECK(g_PropertySheetW(&psh1) == G_IDOK);
    CHECK(g_st.inner_ret == G_IDOK);
    CHECK(g_DestroyPSP(h6) == FALSE);
    CHECK(g_st.destroy_before_release == 1);
    int saw_inner_init = 0;
    int saw_inner_apply = 0;
    for (int i = 0; i < g_st.seq_len; i++) {
        if (g_st.seq[i] == EV_INNER_INIT) saw_inner_init = 1;
        if (g_st.seq[i] == EV_INNER_APPLY) saw_inner_apply = 1;
    }
    CHECK(saw_inner_init == 1 && saw_inner_apply == 1);

    // 7. End-to-end shlwapi #383 ZoneConfigureW with synthetic guest inetcpl.cpl.
    WCHAR tmp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, tmp_root);
    CHECK(tlen > 0u && tlen < MAX_PATH - 64u);
    WCHAR tmp_dir[MAX_PATH];
    WCHAR cpl_path[MAX_PATH];
    int dn = swprintf(tmp_dir, MAX_PATH, L"%lszero_sheet288_%lu", tmp_root, (unsigned long)GetCurrentProcessId());
    CHECK(dn > 0 && dn < MAX_PATH - 20);
    CreateDirectoryW(tmp_dir, NULL);
    int pn = swprintf(cpl_path, MAX_PATH, L"%ls\\inetcpl.cpl", tmp_dir);
    CHECK(pn > 0 && pn < MAX_PATH);
    CHECK(write_inetcpl_with_rsrc(cpl_path));
    CHECK(SetDllDirectoryW(tmp_dir));

    // 7a. Default ZoneConfigureW (builtin shlwapi hInstance + MAKEINTRESOURCEW(0x11a) fallback).
    reset_state(10);
    g_cpl_mode = 0;
    g_cpl_last_hpage = 0u;
    g_cpl_add_ok = 0;
    p_zone_configure_w(NULL, L"https://example.invalid/zone288a");
    CHECK(g_cpl_add_ok == 1 && g_cpl_last_hpage != 0u);
    CHECK(g_DestroyPSP(g_cpl_last_hpage) == FALSE);
    CHECK(GetModuleHandleW(L"inetcpl.cpl") == NULL);
    CHECK(wcscmp(g_st.init_caption, L"Properties") == 0);
    CHECK(wcscmp(g_st.tab_text, L"Zone Tab") == 0);
    CHECK(g_st.apply_count == 1 && g_st.destroy_before_release == 1);

    // 7b. ZoneConfigureW with valid RT_STRING resource 0x11a/0x11b from guest inetcpl.cpl.
    reset_state(11);
    g_cpl_mode = 1;
    g_cpl_last_hpage = 0u;
    g_cpl_add_ok = 0;
    p_zone_configure_w(NULL, L"https://example.invalid/zone288b");
    CHECK(g_cpl_add_ok == 1 && g_cpl_last_hpage != 0u);
    CHECK(g_DestroyPSP(g_cpl_last_hpage) == FALSE);
    CHECK(GetModuleHandleW(L"inetcpl.cpl") == NULL);
    CHECK(wcscmp(g_st.init_caption, L"Properties for Zone Resource") == 0);
    CHECK(wcscmp(g_st.tab_text, L"Zone TabRes") == 0);
    CHECK(g_st.apply_count == 1 && g_st.destroy_before_release == 1);

    // 7c. ZoneConfigureW with textual caption override + PSH_PROPTITLE.
    reset_state(12);
    g_cpl_mode = 2;
    g_cpl_last_hpage = 0u;
    g_cpl_add_ok = 0;
    p_zone_configure_w(NULL, L"https://example.invalid/zone288c");
    CHECK(g_cpl_add_ok == 1 && g_cpl_last_hpage != 0u);
    CHECK(g_DestroyPSP(g_cpl_last_hpage) == FALSE);
    CHECK(GetModuleHandleW(L"inetcpl.cpl") == NULL);
    CHECK(wcscmp(g_st.init_caption, L"Properties for Custom Zones") == 0);
    CHECK(wcscmp(g_st.tab_text, L"Custom Tab") == 0);
    CHECK(g_st.apply_count == 1 && g_st.destroy_before_release == 1);

    CHECK(SetDllDirectoryW(NULL));
    DeleteFileW(cpl_path);
    RemoveDirectoryW(tmp_dir);

    // 8. Negative validation, guard pages, checked callbacks, headless rejection, unsupported modes (W).
    SetLastError(0);
    CHECK(g_PropertySheetW(NULL) == -1);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    // Headless page with NULL pfnDlgProc and no hooks/callback fails honestly without auto-dismiss.
    V1_PSP_W headless_psp;
    memset(&headless_psp, 0, sizeof(headless_psp));
    headless_psp.dwSize = (DWORD)sizeof(headless_psp);
    headless_psp.dwFlags = G_PSP_DLGINDIRECT;
    headless_psp.pszTemplate = (uintptr_t)g_page_tmpl;
    uintptr_t h_headless = g_CreatePSPW(&headless_psp);
    CHECK(h_headless != 0u);
    arr[0] = h_headless;
    SetLastError(0);
    CHECK(g_PropertySheetW(&psh1) == -1);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(g_DestroyPSP(h_headless) == TRUE);

    // Unsupported flags, page count, invalid owner, non-executable callback/dlgproc, ANSI page.
    uintptr_t h_good = create_ext_page(NULL, (uintptr_t)L"Good", 0);
    CHECK(h_good != 0u);
    arr[0] = h_good;

    PSH_V1_W bad_psh = psh1;
    bad_psh.dwFlags = G_PSH_MODELESS;
    CHECK(g_PropertySheetW(&bad_psh) == -1 && GetLastError() == G_ERROR_NOT_SUPPORTED);

    bad_psh = psh1;
    bad_psh.dwFlags = G_PSH_PROPSHEETPAGE;
    CHECK(g_PropertySheetW(&bad_psh) == -1 && GetLastError() == G_ERROR_NOT_SUPPORTED);

    bad_psh = psh1;
    bad_psh.dwFlags = G_PSH_WIZARD;
    CHECK(g_PropertySheetW(&bad_psh) == -1 && GetLastError() == G_ERROR_NOT_SUPPORTED);

    bad_psh = psh1;
    bad_psh.nPages = 2u;
    CHECK(g_PropertySheetW(&bad_psh) == -1 && GetLastError() == G_ERROR_NOT_SUPPORTED);

    bad_psh = psh1;
    bad_psh.nPages = 0u;
    CHECK(g_PropertySheetW(&bad_psh) == -1 && GetLastError() == G_ERROR_INVALID_PARAMETER);

    bad_psh = psh1;
    bad_psh.nStartPage = 1u;
    CHECK(g_PropertySheetW(&bad_psh) == -1 && GetLastError() == G_ERROR_INVALID_PARAMETER);

    bad_psh = psh1;
    bad_psh.hwndParent = (HWND)(uintptr_t)0xDEADBEEFu;
    CHECK(g_PropertySheetW(&bad_psh) == -1 && GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    // Non-executable data pointer as sheet callback rejected before execution.
    BYTE rw_code[16];
    memset(rw_code, 0xC3, sizeof(rw_code));
    bad_psh = psh1;
    bad_psh.dwFlags = G_PSH_USECALLBACK;
    bad_psh.pfnCallback = (uintptr_t)rw_code;
    CHECK(g_PropertySheetW(&bad_psh) == -1 && GetLastError() == G_ERROR_INVALID_PARAMETER);

    // Unknown handle rejected.
    uintptr_t bogus[1] = { 0x50FF9999u };
    bad_psh = psh1;
    bad_psh.phpage = bogus;
    CHECK(g_PropertySheetW(&bad_psh) == -1 && GetLastError() == G_ERROR_INVALID_HANDLE);
    CHECK(g_DestroyPSP(h_good) == TRUE);

    // Non-executable page callback rejected cleanly.
    V1_PSP_W bad_cb_psp = headless_psp;
    bad_cb_psp.dwFlags = G_PSP_DLGINDIRECT | G_PSP_USECALLBACK;
    bad_cb_psp.pfnDlgProc = (uintptr_t)(void *)&guest_page_dlg_proc;
    bad_cb_psp.pfnCallback = (uintptr_t)rw_code;
    uintptr_t h_bad_cb = g_CreatePSPW(&bad_cb_psp);
    CHECK(h_bad_cb != 0u);
    arr[0] = h_bad_cb;
    CHECK(g_PropertySheetW(&psh1) == -1 && GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(g_DestroyPSP(h_bad_cb) == TRUE);

    // Unsupported PSP flag rejected cleanly.
    V1_PSP_W bad_flag_psp = headless_psp;
    bad_flag_psp.dwFlags = G_PSP_DLGINDIRECT | G_PSP_USEHICON;
    bad_flag_psp.pfnDlgProc = (uintptr_t)(void *)&guest_page_dlg_proc;
    uintptr_t h_bad_flag = g_CreatePSPW(&bad_flag_psp);
    CHECK(h_bad_flag != 0u);
    arr[0] = h_bad_flag;
    CHECK(g_PropertySheetW(&psh1) == -1 && GetLastError() == G_ERROR_NOT_SUPPORTED);
    CHECK(g_DestroyPSP(h_bad_flag) == TRUE);

    // ANSI page rejected cleanly by PropertySheetW.
    V1_PSP_W ansi_psp = headless_psp;
    ansi_psp.pfnDlgProc = (uintptr_t)(void *)&guest_page_dlg_proc;
    uintptr_t h_ansi = g_CreatePSPA(&ansi_psp);
    CHECK(h_ansi != 0u);
    arr[0] = h_ansi;
    CHECK(g_PropertySheetW(&psh1) == -1 && GetLastError() == G_ERROR_NOT_SUPPORTED);
    CHECK(g_DestroyPSP(h_ansi) == TRUE);

    // Guard-page straddling tests (0x4000 stride on Apple Silicon).
    BYTE *guard = (BYTE *)VirtualAlloc(NULL, GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old_prot = 0u;
    CHECK(guard != NULL);
    CHECK(VirtualProtect(guard + GUARD_STRIDE, GUARD_STRIDE, PAGE_NOACCESS, &old_prot));

    BYTE *straddle_psh = guard + GUARD_STRIDE - 16u;
    put_u32(straddle_psh, (uint32_t)sizeof(PSH_V1_W));
    CHECK(g_PropertySheetW(straddle_psh) == -1 && GetLastError() == G_ERROR_NOACCESS);

    BYTE *straddle_str = guard + GUARD_STRIDE - 2u;
    put_u16(straddle_str, (uint16_t)L'Q');
    uintptr_t h_g = create_ext_page(NULL, (uintptr_t)L"GuardTab", 0);
    CHECK(h_g != 0u);
    arr[0] = h_g;
    bad_psh = psh1;
    bad_psh.pszCaption = (uintptr_t)straddle_str;
    CHECK(g_PropertySheetW(&bad_psh) == -1 && GetLastError() == G_ERROR_NOACCESS);
    CHECK(g_DestroyPSP(h_g) == TRUE);

    V1_PSP_W guard_title_psp = headless_psp;
    guard_title_psp.dwFlags = G_PSP_DLGINDIRECT | G_PSP_USETITLE;
    guard_title_psp.pszTitle = (uintptr_t)straddle_str;
    CHECK(g_CreatePSPW(&guard_title_psp) == 0u && GetLastError() == G_ERROR_NOACCESS);

    BYTE *straddle_tmpl = guard + GUARD_STRIDE - 8u;
    memset(straddle_tmpl, 0, 8u);
    V1_PSP_W guard_tmpl_psp = headless_psp;
    guard_tmpl_psp.pszTemplate = (uintptr_t)straddle_tmpl;
    guard_tmpl_psp.pfnDlgProc = (uintptr_t)(void *)&guest_page_dlg_proc;
    uintptr_t h_gt = g_CreatePSPW(&guard_tmpl_psp);
    CHECK(h_gt != 0u);
    arr[0] = h_gt;
    CHECK(g_PropertySheetW(&psh1) == -1 && GetLastError() == G_ERROR_NOACCESS);
    CHECK(g_DestroyPSP(h_gt) == TRUE);

    // 9. Modal ANSI single-page PropertySheetA (positive actions, unaligned checked memory,
    //    ANSI RT_DIALOG/RT_STRING resources, callback revalidation, and unsupported/guard cases).

    // 9a. Happy-path OK + Apply + vetoes + reentrant WM_COMMAND + PSM_SETTITLEA + TCM_GETITEMA
    //     + unaligned PROPSHEETHEADERA/caption/phpage/PROPSHEETPAGEA/DLGTEMPLATE.
    reset_state(1);
    BYTE odd_tmpl_a[sizeof(g_page_tmpl) + 4];
    memset(odd_tmpl_a, 0x22u, sizeof(odd_tmpl_a));
    memcpy(odd_tmpl_a + 1, g_page_tmpl, sizeof(g_page_tmpl));
    uintptr_t ha1 = create_ext_ansi_page(
        NULL, (uintptr_t)(odd_tmpl_a + 1), 1, (uintptr_t)"Ansi Tab", 1, 1
    );
    CHECK(ha1 != 0u);
    g_st.tracked_hpage = ha1;

    static const char kCapA[] = "AnsiNet";
    BYTE odd_cap_a[sizeof(kCapA) + 4];
    memset(odd_cap_a, 0x5Au, sizeof(odd_cap_a));
    memcpy(odd_cap_a + 1, kCapA, sizeof(kCapA));

    BYTE odd_pages_a[sizeof(uintptr_t) + 4];
    memset(odd_pages_a, 0xA5u, sizeof(odd_pages_a));
    memcpy(odd_pages_a + 1, &ha1, sizeof(ha1));

    PSH_V2_W psh2a;
    memset(&psh2a, 0, sizeof(psh2a));
    psh2a.dwSize = (DWORD)sizeof(psh2a);
    psh2a.dwFlags = G_PSH_PROPTITLE | G_PSH_USECALLBACK;
    psh2a.pszCaption = (uintptr_t)(odd_cap_a + 1);
    psh2a.nPages = 1u;
    psh2a.phpage = (uintptr_t *)(void *)(odd_pages_a + 1);
    psh2a.pfnCallback = (uintptr_t)(void *)&guest_ansi_sheet_cb;

    BYTE odd_psh_a[sizeof(psh2a) + 4];
    memset(odd_psh_a, 0x33u, sizeof(odd_psh_a));
    memcpy(odd_psh_a + 1, &psh2a, sizeof(psh2a));

    intptr_t reta1 = p_comctl_sheet_a(odd_psh_a + 1);
    CHECK(reta1 == G_IDOK);
    CHECK(g_DestroyPSP(ha1) == FALSE);
    CHECK(g_st.handle_consumed_in_cb == 1);
    CHECK(g_st.had_child_ctrl == 1);
    CHECK(g_st.destroy_before_release == 1);
    CHECK(g_st.sheet_is_unicode == 0 && g_st.page_is_unicode == 0);
    CHECK(g_st.tab_count == 1 && g_st.tab_cursel == 0);
    CHECK(strcmp(g_st.sheet_caption_a, "Properties for AnsiNet") == 0);
    CHECK(strcmp(g_st.init_caption_a, "Properties for AnsiNet") == 0);
    CHECK(strcmp(g_st.updated_caption_a, "Properties for AnsiUpdated") == 0);
    CHECK(strcmp(g_st.init_psp_title_a, "Ansi Tab") == 0);
    CHECK(strcmp(g_st.tab_text_a, "Ansi Tab") == 0);
    CHECK(wcscmp(g_st.tab_text, L"Ansi Tab") == 0);
    CHECK(g_st.seq_len == (int)(sizeof(kExpectedSeq1) / sizeof(kExpectedSeq1[0])));
    for (int i = 0; i < g_st.seq_len; i++) {
        CHECK(g_st.seq[i] == kExpectedSeq1[i]);
    }

    // 9b. ANSI Cancel (PSN_QUERYCANCEL veto), WM_CLOSE, PSM_RESTARTWINDOWS, PSPCB_CREATE veto, nested.
    reset_state(2);
    uintptr_t ha2 = create_ext_ansi_page(NULL, (uintptr_t)g_page_tmpl, 1, (uintptr_t)"Cancel A", 1, 1);
    CHECK(ha2 != 0u);
    g_st.tracked_hpage = ha2;
    arr[0] = ha2;
    CHECK(g_PropertySheetA(&psh1) == 0);
    CHECK(g_DestroyPSP(ha2) == FALSE);
    CHECK(g_st.querycancel_count == 2);
    CHECK(g_st.destroy_before_release == 1);
    CHECK(g_st.seq_len >= 6 && g_st.seq[g_st.seq_len - 1] == EV_PSPCB_RELEASE);
    int saw_reset0_a = 0;
    for (int i = 0; i < g_st.seq_len; i++) {
        if (g_st.seq[i] == EV_RESET_0) saw_reset0_a = 1;
    }
    CHECK(saw_reset0_a == 1);

    reset_state(3);
    uintptr_t ha3 = create_ext_ansi_page(NULL, (uintptr_t)g_page_tmpl, 1, (uintptr_t)"Close A", 1, 0);
    CHECK(ha3 != 0u);
    arr[0] = ha3;
    CHECK(g_PropertySheetA(&psh1) == 0);
    CHECK(g_DestroyPSP(ha3) == FALSE);
    int saw_reset1_a = 0;
    for (int i = 0; i < g_st.seq_len; i++) {
        if (g_st.seq[i] == EV_RESET_1) saw_reset1_a = 1;
    }
    CHECK(saw_reset1_a == 1);

    reset_state(4);
    uintptr_t ha4 = create_ext_ansi_page(NULL, (uintptr_t)g_page_tmpl, 1, (uintptr_t)"Restart A", 1, 0);
    CHECK(ha4 != 0u);
    arr[0] = ha4;
    CHECK(g_PropertySheetA(&psh1) == G_ID_PSRESTARTWINDOWS);
    CHECK(g_DestroyPSP(ha4) == FALSE);

    reset_state(5);
    uintptr_t ha5 = create_ext_ansi_page(NULL, (uintptr_t)g_page_tmpl, 1, (uintptr_t)"Veto A", 1, 1);
    CHECK(ha5 != 0u);
    g_st.tracked_hpage = ha5;
    arr[0] = ha5;
    CHECK(g_PropertySheetA(&psh1) == -1);
    CHECK(g_DestroyPSP(ha5) == FALSE);
    CHECK(g_st.seq_len == 2 && g_st.seq[0] == EV_PSPCB_CREATE && g_st.seq[1] == EV_PSPCB_RELEASE);

    reset_state(6);
    uintptr_t ha6 = create_ext_ansi_page(NULL, (uintptr_t)g_page_tmpl, 1, (uintptr_t)"Outer A", 1, 1);
    CHECK(ha6 != 0u);
    g_st.tracked_hpage = ha6;
    arr[0] = ha6;
    CHECK(p_comctl_sheet_alias(&psh1) == G_IDOK);
    CHECK(g_st.inner_ret == G_IDOK);
    CHECK(g_DestroyPSP(ha6) == FALSE);
    CHECK(g_st.destroy_before_release == 1);
    int saw_inner_init_a = 0;
    int saw_inner_apply_a = 0;
    for (int i = 0; i < g_st.seq_len; i++) {
        if (g_st.seq[i] == EV_INNER_INIT) saw_inner_init_a = 1;
        if (g_st.seq[i] == EV_INNER_APPLY) saw_inner_apply_a = 1;
    }
    CHECK(saw_inner_init_a == 1 && saw_inner_apply_a == 1);

    // 9c. ANSI RT_DIALOG resource templates (named ANSI string & numeric ID) + RT_STRING resources.
    WCHAR ansi_dir[MAX_PATH];
    WCHAR ansi_dll_path[MAX_PATH];
    int adn = swprintf(
        ansi_dir, MAX_PATH, L"%lszero_sheet288_a_%lu", tmp_root, (unsigned long)GetCurrentProcessId()
    );
    CHECK(adn > 0 && adn < MAX_PATH - 24);
    CreateDirectoryW(ansi_dir, NULL);
    int apn = swprintf(ansi_dll_path, MAX_PATH, L"%ls\\ansi_res288.dll", ansi_dir);
    CHECK(apn > 0 && apn < MAX_PATH);
    CHECK(write_ansi_res_dll(ansi_dll_path));
    HMODULE ansi_mod = LoadLibraryW(ansi_dll_path);
    CHECK(ansi_mod != NULL);

    // 9c-1: Named ANSI RT_DIALOG ("ANSI_PAGE_DLG", snapshotted) + MAKEINTRESOURCEA(0x11a) caption.
    reset_state(10);
    uintptr_t ha_named = create_ext_ansi_page(
        (HINSTANCE)ansi_mod, (uintptr_t)"ANSI_PAGE_DLG", 0, 0u, 0, 1
    );
    CHECK(ha_named != 0u);
    g_st.tracked_hpage = ha_named;
    arr[0] = ha_named;
    PSH_V1_W rsrc_psh_a;
    memset(&rsrc_psh_a, 0, sizeof(rsrc_psh_a));
    rsrc_psh_a.dwSize = (DWORD)sizeof(rsrc_psh_a);
    rsrc_psh_a.dwFlags = G_PSH_PROPTITLE;
    rsrc_psh_a.hInstance = (HINSTANCE)ansi_mod;
    rsrc_psh_a.pszCaption = G_IDS_ZONE_CAPTION;
    rsrc_psh_a.nPages = 1u;
    rsrc_psh_a.phpage = arr;
    CHECK(p_comctl6_sheet_alias(&rsrc_psh_a) == G_IDOK);
    CHECK(g_DestroyPSP(ha_named) == FALSE);
    CHECK(g_st.had_child_ctrl == 1 && g_st.destroy_before_release == 1);
    CHECK(g_st.sheet_is_unicode == 0 && g_st.page_is_unicode == 0);
    CHECK(strcmp(g_st.init_caption_a, "Properties for Ansi Rsrc Cap") == 0);
    CHECK(strcmp(g_st.init_psp_tmpl_a, "ANSI_PAGE_DLG") == 0);
    CHECK(strcmp(g_st.tab_text_a, "Named Rsrc Tab") == 0);

    // 9c-2: Numeric ID RT_DIALOG (201) + MAKEINTRESOURCEA(0x11b) tab title.
    reset_state(11);
    uintptr_t ha_id = create_ext_ansi_page(
        (HINSTANCE)ansi_mod, (uintptr_t)201u, 0, G_IDS_ZONE_TAB, 1, 1
    );
    CHECK(ha_id != 0u);
    g_st.tracked_hpage = ha_id;
    arr[0] = ha_id;
    CHECK(g_PropertySheetA(&rsrc_psh_a) == G_IDOK);
    CHECK(g_DestroyPSP(ha_id) == FALSE);
    CHECK(g_st.had_child_ctrl == 1 && g_st.destroy_before_release == 1);
    CHECK(strcmp(g_st.tab_text_a, "Ansi Rsrc Tab") == 0);

    CHECK(FreeLibrary(ansi_mod));
    DeleteFileW(ansi_dll_path);
    RemoveDirectoryW(ansi_dir);

    // 9d. Runtime callback revalidation: revoking exec page during PSCB_PRECREATE rejects cleanly.
    BYTE *exec_stub = (BYTE *)VirtualAlloc(NULL, GUARD_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(exec_stub != NULL);
    static const BYTE kRet1Stub[6] = { 0xB8u, 0x01u, 0x00u, 0x00u, 0x00u, 0xC3u }; // mov eax, 1; ret
    memcpy(exec_stub, kRet1Stub, sizeof(kRet1Stub));
    CHECK(VirtualProtect(exec_stub, GUARD_STRIDE, PAGE_EXECUTE_READ, &old_prot));

    // Revoke page_callback inside PSCB_PRECREATE -> rejected before PSPCB_CREATE & PSPCB_RELEASE.
    reset_state(10);
    V1_PSP_W rev_cb_psp = headless_psp;
    rev_cb_psp.dwFlags = G_PSP_DLGINDIRECT | G_PSP_USECALLBACK;
    rev_cb_psp.pfnDlgProc = (uintptr_t)(void *)&guest_ansi_page_dlg_proc;
    rev_cb_psp.pfnCallback = (uintptr_t)exec_stub;
    uintptr_t h_rev_cb = g_CreatePSPA(&rev_cb_psp);
    CHECK(h_rev_cb != 0u);
    arr[0] = h_rev_cb;
    g_st.revoke_page = exec_stub;
    PSH_V1_W rev_psh = psh1;
    rev_psh.dwFlags = G_PSH_USECALLBACK;
    rev_psh.pfnCallback = (uintptr_t)(void *)&guest_ansi_sheet_cb;
    SetLastError(0);
    CHECK(g_PropertySheetA(&rev_psh) == -1 && GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(g_DestroyPSP(h_rev_cb) == FALSE);
    CHECK(g_st.seq_len == 1 && g_st.seq[0] == EV_PSCB_PRECREATE);

    // Revoke page_dlg_proc inside PSCB_PRECREATE -> PSPCB_CREATE + PSCB_INITIALIZED run,
    // rejected before CreateDialogIndirectParamA, PSPCB_RELEASE still runs.
    CHECK(VirtualProtect(exec_stub, GUARD_STRIDE, PAGE_EXECUTE_READ, &old_prot));
    reset_state(10);
    EXT_PSP_W rev_dlg_psp;
    memset(&rev_dlg_psp, 0, sizeof(rev_dlg_psp));
    rev_dlg_psp.dwSize = (DWORD)sizeof(rev_dlg_psp);
    rev_dlg_psp.dwFlags = G_PSP_DLGINDIRECT | G_PSP_USECALLBACK;
    rev_dlg_psp.pszTemplate = (uintptr_t)g_page_tmpl;
    rev_dlg_psp.pfnDlgProc = (uintptr_t)exec_stub;
    rev_dlg_psp.pfnCallback = (uintptr_t)(void *)&guest_page_cb;
    rev_dlg_psp.customTag = 0xCAFE288012345678ULL;
    uintptr_t h_rev_dlg = g_CreatePSPA(&rev_dlg_psp);
    CHECK(h_rev_dlg != 0u);
    arr[0] = h_rev_dlg;
    g_st.revoke_page = exec_stub;
    SetLastError(0);
    CHECK(g_PropertySheetA(&rev_psh) == -1 && GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(g_DestroyPSP(h_rev_dlg) == FALSE);
    CHECK(
        g_st.seq_len == 4
        && g_st.seq[0] == EV_PSCB_PRECREATE
        && g_st.seq[1] == EV_PSPCB_CREATE
        && g_st.seq[2] == EV_PSCB_INITIALIZED
        && g_st.seq[3] == EV_PSPCB_RELEASE
    );
    CHECK(VirtualFree(exec_stub, 0, MEM_RELEASE));

    // 9e. ANSI negative validation, mixed W-page rejection, headless, unsupported modes & guard pages.
    SetLastError(0);
    CHECK(g_PropertySheetA(NULL) == -1 && GetLastError() == G_ERROR_INVALID_PARAMETER);

    uintptr_t h_headless_a = g_CreatePSPA(&headless_psp);
    CHECK(h_headless_a != 0u);
    arr[0] = h_headless_a;
    SetLastError(0);
    CHECK(g_PropertySheetA(&psh1) == -1 && GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(g_DestroyPSP(h_headless_a) == TRUE);

    // Unicode page rejected cleanly by PropertySheetA (handle preserved).
    uintptr_t h_wide_for_a = create_ext_page(NULL, (uintptr_t)L"WideForA", 0);
    CHECK(h_wide_for_a != 0u);
    arr[0] = h_wide_for_a;
    SetLastError(0);
    CHECK(g_PropertySheetA(&psh1) == -1 && GetLastError() == G_ERROR_NOT_SUPPORTED);
    CHECK(g_DestroyPSP(h_wide_for_a) == TRUE);

    uintptr_t h_good_a = create_ext_ansi_page(NULL, (uintptr_t)g_page_tmpl, 1, (uintptr_t)"GoodA", 1, 0);
    CHECK(h_good_a != 0u);
    arr[0] = h_good_a;

    bad_psh = psh1;
    bad_psh.dwFlags = G_PSH_MODELESS;
    CHECK(g_PropertySheetA(&bad_psh) == -1 && GetLastError() == G_ERROR_NOT_SUPPORTED);

    bad_psh = psh1;
    bad_psh.dwFlags = G_PSH_PROPSHEETPAGE;
    CHECK(g_PropertySheetA(&bad_psh) == -1 && GetLastError() == G_ERROR_NOT_SUPPORTED);

    bad_psh = psh1;
    bad_psh.dwFlags = G_PSH_WIZARD;
    CHECK(g_PropertySheetA(&bad_psh) == -1 && GetLastError() == G_ERROR_NOT_SUPPORTED);

    bad_psh = psh1;
    bad_psh.nPages = 2u;
    CHECK(g_PropertySheetA(&bad_psh) == -1 && GetLastError() == G_ERROR_NOT_SUPPORTED);

    bad_psh = psh1;
    bad_psh.nPages = 0u;
    CHECK(g_PropertySheetA(&bad_psh) == -1 && GetLastError() == G_ERROR_INVALID_PARAMETER);

    bad_psh = psh1;
    bad_psh.nStartPage = 1u;
    CHECK(g_PropertySheetA(&bad_psh) == -1 && GetLastError() == G_ERROR_INVALID_PARAMETER);

    bad_psh = psh1;
    bad_psh.hwndParent = (HWND)(uintptr_t)0xDEADBEEFu;
    CHECK(g_PropertySheetA(&bad_psh) == -1 && GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    bad_psh = psh1;
    bad_psh.dwFlags = G_PSH_USECALLBACK;
    bad_psh.pfnCallback = (uintptr_t)rw_code;
    CHECK(g_PropertySheetA(&bad_psh) == -1 && GetLastError() == G_ERROR_INVALID_PARAMETER);

    bad_psh = psh1;
    bad_psh.phpage = bogus;
    CHECK(g_PropertySheetA(&bad_psh) == -1 && GetLastError() == G_ERROR_INVALID_HANDLE);

    // Guard-page straddling checks for PropertySheetA & CreatePropertySheetPageA.
    CHECK(g_PropertySheetA(straddle_psh) == -1 && GetLastError() == G_ERROR_NOACCESS);

    BYTE *straddle_ansi = guard + GUARD_STRIDE - 1u;
    *straddle_ansi = 'Q';
    bad_psh = psh1;
    bad_psh.pszCaption = (uintptr_t)straddle_ansi;
    CHECK(g_PropertySheetA(&bad_psh) == -1 && GetLastError() == G_ERROR_NOACCESS);
    CHECK(g_DestroyPSP(h_good_a) == TRUE);

    V1_PSP_W guard_title_psp_a = headless_psp;
    guard_title_psp_a.dwFlags = G_PSP_DLGINDIRECT | G_PSP_USETITLE;
    guard_title_psp_a.pszTitle = (uintptr_t)straddle_ansi;
    CHECK(g_CreatePSPA(&guard_title_psp_a) == 0u && GetLastError() == G_ERROR_NOACCESS);

    V1_PSP_W guard_tmpl_name_a = headless_psp;
    guard_tmpl_name_a.dwFlags = 0u;
    guard_tmpl_name_a.pszTemplate = (uintptr_t)straddle_ansi;
    CHECK(g_CreatePSPA(&guard_tmpl_name_a) == 0u && GetLastError() == G_ERROR_NOACCESS);

    memset(straddle_tmpl, 0, 8u);
    V1_PSP_W guard_tmpl_psp_a = headless_psp;
    guard_tmpl_psp_a.pszTemplate = (uintptr_t)straddle_tmpl;
    guard_tmpl_psp_a.pfnDlgProc = (uintptr_t)(void *)&guest_ansi_page_dlg_proc;
    uintptr_t h_gt_a = g_CreatePSPA(&guard_tmpl_psp_a);
    CHECK(h_gt_a != 0u);
    arr[0] = h_gt_a;
    CHECK(g_PropertySheetA(&psh1) == -1 && GetLastError() == G_ERROR_NOACCESS);
    CHECK(g_DestroyPSP(h_gt_a) == TRUE);

    CHECK(VirtualFree(guard, 0, MEM_RELEASE));

    puts("PASS zero_sheet288");
    return 0;
}
