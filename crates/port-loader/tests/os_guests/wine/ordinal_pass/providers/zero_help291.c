// Dynamic Win64 guest test for modal MB_HELP support in user32!MessageBoxIndirectA/W
// and MessageBoxExA/W (user32/misc/msgbox.rs + help291.rs).
//
// Retail Win64 evidence:
// - Windows x64 user32.dll (`RSDS 5DC7B0A51BF6597FC22DF9AE5F2D1C851`, `user32.pdb`):
//   - MessageBoxIndirectW (0x8f800), MessageBoxIndirectA (0x634f0)
//   - MessageBoxWorker (0x63704), SoftModalMessageBox (0x30ae0)
//   - MB_DlgProc (0x56310, cold tail 0xa89b0), SendHelpMessage (0x8f274)
//
// Exercises:
// - Checked unaligned (+1) MSGBOXPARAMSA/W (80 bytes), 0x4000 PAGE_NOACCESS guard
//   boundaries, invalid cbSize, invalid/unsupported flags, invalid owner HWND.
// - Headless refusal without any guest driver: MB_OK|MB_HELP and MB_OKCANCEL|MB_HELP
//   return 0 with ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION (1459; zero auto-accept).
// - Real modal MB_HELP dialog driven via WH_CALLWNDPROC:
//   * WM_HELP delivery to hwndOwner (40-byte HELPINFO: cbSize=40, iContextType=1,
//     iCtrlId=IDHELP(9), hItemHandle=hdlg, dwContextId=live GetWindowContextHelpId)
//     via Help button BM_CLICK, child button VK_F1, child WM_HELP bubbling,
//     autorepeat F1 ignored, dynamic SetWindowContextHelpId update, MB_DEFBUTTON3
//     focusing IDHELP, MB_YESNO ignoring WM_CLOSE, owner disabled/restored.
//   * MessageBoxIndirectA with unaligned struct and guest lpfnMsgBoxCallback:
//     Help button + F1 invoke callback directly without notifying hwndOwner,
//     nested MB_HELP dialog (MB_YESNOCANCEL|MB_HELP|MB_DEFBUTTON4) from inside
//     callback, MB_OK|MB_HELP WM_CLOSE -> IDOK, and EndDialog from callback.
//   * Lifetime checks: non-executable callback rejected without crash, executable
//     VirtualAlloc(PAGE_EXECUTE_READWRITE) callback succeeding before VirtualProtect
//     to PAGE_NOACCESS and safely failing ERROR_INVALID_PARAMETER after revocation,
//     owner destroyed mid-dialog during WM_HELP without crash, and MB_TASKMODAL
//     top-level window disabling/restoration.
//   * MessageBoxExW with MB_HELP and shlwapi.dll ordinal #108 forward.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define G_ERROR_NOT_SUPPORTED                    50u
#define G_ERROR_INVALID_PARAMETER                87u
#define G_ERROR_NOACCESS                         998u
#define G_ERROR_INVALID_FLAGS                    1004u
#define G_ERROR_INVALID_WINDOW_HANDLE            1400u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_WH_CALLWNDPROC                         4
#define G_WM_CLOSE                               0x0010u
#define G_WM_SHOWWINDOW                          0x0018u
#define G_WM_HELP                                0x0053u
#define G_BM_CLICK                               0x00F5u
#define G_WM_KEYDOWN                             0x0100u
#define G_VK_F1                                  0x70u

#define G_IDOK                                   1
#define G_IDCANCEL                               2
#define G_IDRETRY                                4
#define G_IDYES                                  6
#define G_IDNO                                   7
#define G_IDHELP                                 9
#define G_IDTEXT                                 0xFFFF
#define G_HELPINFO_WINDOW                        1

#define G_MB_OK                                  0x00000000u
#define G_MB_OKCANCEL                            0x00000001u
#define G_MB_ABORTRETRYIGNORE                    0x00000002u
#define G_MB_YESNOCANCEL                         0x00000003u
#define G_MB_YESNO                               0x00000004u
#define G_MB_USERICON                            0x00000080u
#define G_MB_DEFBUTTON3                          0x00000200u
#define G_MB_DEFBUTTON4                          0x00000300u
#define G_MB_SYSTEMMODAL                         0x00001000u
#define G_MB_TASKMODAL                           0x00002000u
#define G_MB_HELP                                0x00004000u
#define G_MB_DEFAULT_DESKTOP_ONLY                0x00020000u
#define G_MB_SERVICE_NOTIFICATION                0x00200000u

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

typedef struct {
    UINT      cbSize;
    int       iContextType;
    int       iCtrlId;
    DWORD     _pad0;
    HANDLE    hItemHandle;
    DWORD_PTR dwContextId;
    POINT     MousePos;
} G_HELPINFO;

typedef void (CALLBACK *PFN_MsgBoxCallback)(G_HELPINFO *);

typedef struct {
    UINT               cbSize;
    DWORD              _pad0;
    HWND               hwndOwner;
    HINSTANCE          hInstance;
    LPCSTR             lpszText;
    LPCSTR             lpszCaption;
    DWORD              dwStyle;
    DWORD              _pad1;
    LPCSTR             lpszIcon;
    DWORD_PTR          dwContextHelpId;
    PFN_MsgBoxCallback lpfnMsgBoxCallback;
    DWORD              dwLanguageId;
    DWORD              _pad2;
} G_MSGBOXPARAMSA;

typedef struct {
    UINT               cbSize;
    DWORD              _pad0;
    HWND               hwndOwner;
    HINSTANCE          hInstance;
    LPCWSTR            lpszText;
    LPCWSTR            lpszCaption;
    DWORD              dwStyle;
    DWORD              _pad1;
    LPCWSTR            lpszIcon;
    DWORD_PTR          dwContextHelpId;
    PFN_MsgBoxCallback lpfnMsgBoxCallback;
    DWORD              dwLanguageId;
    DWORD              _pad2;
} G_MSGBOXPARAMSW;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT size");
_Static_assert(sizeof(G_HELPINFO) == 40, "HELPINFO size");
_Static_assert(sizeof(G_MSGBOXPARAMSA) == 80, "MSGBOXPARAMSA size");
_Static_assert(sizeof(G_MSGBOXPARAMSW) == 80, "MSGBOXPARAMSW size");

typedef int     (WINAPI *fn_MessageBoxIndirectA)(const void *);
typedef int     (WINAPI *fn_MessageBoxIndirectW)(const void *);
typedef int     (WINAPI *fn_MessageBoxExA)(HWND, LPCSTR, LPCSTR, UINT, WORD);
typedef int     (WINAPI *fn_MessageBoxExW)(HWND, LPCWSTR, LPCWSTR, UINT, WORD);
typedef ATOM    (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindow)(HWND);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetDlgCtrlID)(HWND);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef HWND    (WINAPI *fn_GetFocus)(void);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_EndDialog)(HWND, INT_PTR);
typedef DWORD   (WINAPI *fn_GetWindowContextHelpId)(HWND);
typedef BOOL    (WINAPI *fn_SetWindowContextHelpId)(HWND, DWORD);

static fn_MessageBoxIndirectW    g_MessageBoxIndirectW;
static fn_DefWindowProcW         g_DefWindowProcW;
static fn_DestroyWindow          g_DestroyWindow;
static fn_IsWindowEnabled        g_IsWindowEnabled;
static fn_CallNextHookEx         g_CallNextHookEx;
static fn_GetDlgItem             g_GetDlgItem;
static fn_GetDlgCtrlID           g_GetDlgCtrlID;
static fn_GetWindowTextW         g_GetWindowTextW;
static fn_GetFocus               g_GetFocus;
static fn_PostMessageW           g_PostMessageW;
static fn_SendMessageW           g_SendMessageW;
static fn_EndDialog              g_EndDialog;
static fn_GetWindowContextHelpId g_GetWindowContextHelpId;
static fn_SetWindowContextHelpId g_SetWindowContextHelpId;

#define MAX_EVENTS 16

typedef struct {
    UINT      cbSize;
    int       iContextType;
    int       iCtrlId;
    HWND      hwndItem;
    DWORD_PTR dwContextId;
} HelpRecord;

static HelpRecord g_owner_helps[MAX_EVENTS];
static int        g_owner_help_count = 0;
static HelpRecord g_cb_helps[MAX_EVENTS];
static int        g_cb_help_count = 0;

static BOOL       g_destroy_owner_on_help = FALSE;
static BOOL       g_end_from_cb           = FALSE;
static INT_PTR    g_end_from_cb_code      = 0;
static HWND       g_nested_owner          = NULL;
static int        g_nested_result         = 0;

enum {
    MODE_NONE               = 0,
    MODE_OWNER_FULL         = 1,
    MODE_CB_ANSI            = 2,
    MODE_NESTED_OUTER       = 3,
    MODE_NESTED_INNER       = 4,
    MODE_END_FROM_CB        = 5,
    MODE_BAD_CB             = 6,
    MODE_REVOKED_EXEC_CB    = 7,
    MODE_DESTROY_OWNER      = 8,
    MODE_TASKMODAL_OK       = 9,
    MODE_EX_OR_SHLWAPI_HELP = 10
};

static int    g_mode_queue[8];
static int    g_mode_head = 0;
static int    g_mode_tail = 0;
static HWND   g_check_owner = NULL;
static HWND   g_cap_dlg = NULL;
static int    g_cap_focus_id = 0;
static BOOL   g_cap_owner_disabled = FALSE;
static DWORD  g_cap_init_ctx_id = 0;
static DWORD  g_cap_bad_cb_err = 0;
static volatile DWORD g_exec_calls = 0;
static DWORD  g_cap_post_revoke_err = 0;
static BYTE  *g_exec_stub_page = NULL;
static WCHAR  g_cap_title[128];
static WCHAR  g_cap_body[256];

static void reset_capture(void) {
    g_owner_help_count = 0;
    g_cb_help_count = 0;
    g_destroy_owner_on_help = FALSE;
    g_end_from_cb = FALSE;
    g_end_from_cb_code = 0;
    g_nested_owner = NULL;
    g_nested_result = 0;
    g_mode_head = 0;
    g_mode_tail = 0;
    g_check_owner = NULL;
    g_cap_dlg = NULL;
    g_cap_focus_id = 0;
    g_cap_owner_disabled = FALSE;
    g_cap_init_ctx_id = 0;
    g_cap_bad_cb_err = 0;
    g_exec_calls = 0;
    g_cap_post_revoke_err = 0;
    g_cap_title[0] = 0;
    g_cap_body[0] = 0;
}

static void push_mode(int mode) {
    g_mode_queue[g_mode_tail++] = mode;
}

static LRESULT CALLBACK owner_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == G_WM_HELP && lp != 0) {
        const G_HELPINFO *hi = (const G_HELPINFO *)(uintptr_t)lp;
        if (g_owner_help_count < MAX_EVENTS) {
            HelpRecord *r = &g_owner_helps[g_owner_help_count++];
            r->cbSize       = hi->cbSize;
            r->iContextType = hi->iContextType;
            r->iCtrlId      = hi->iCtrlId;
            r->hwndItem     = (HWND)hi->hItemHandle;
            r->dwContextId  = hi->dwContextId;
        }
        if (g_destroy_owner_on_help) {
            g_destroy_owner_on_help = FALSE;
            g_DestroyWindow(hwnd);
        }
        return 1;
    }
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

static void CALLBACK guest_help_callback(G_HELPINFO *hi) {
    if (hi != NULL && g_cb_help_count < MAX_EVENTS) {
        HelpRecord *r = &g_cb_helps[g_cb_help_count++];
        r->cbSize       = hi->cbSize;
        r->iContextType = hi->iContextType;
        r->iCtrlId      = hi->iCtrlId;
        r->hwndItem     = (HWND)hi->hItemHandle;
        r->dwContextId  = hi->dwContextId;
    }
    if (g_end_from_cb && hi != NULL) {
        g_end_from_cb = FALSE;
        g_EndDialog((HWND)hi->hItemHandle, g_end_from_cb_code);
        return;
    }
    if (g_nested_owner != NULL && hi != NULL) {
        HWND nested_owner = g_nested_owner;
        g_nested_owner = NULL;
        G_MSGBOXPARAMSW inner;
        memset(&inner, 0, sizeof(inner));
        inner.cbSize          = sizeof(inner);
        inner.hwndOwner       = nested_owner;
        inner.lpszText        = L"Inner modal";
        inner.lpszCaption     = L"Inner Cap";
        inner.dwStyle         = G_MB_YESNOCANCEL | G_MB_DEFBUTTON4 | G_MB_HELP;
        inner.dwContextHelpId = 0x9999u;
        inner.dwLanguageId    = 0x0409u;
        g_nested_result = g_MessageBoxIndirectW(&inner);
        g_PostMessageW((HWND)hi->hItemHandle, G_WM_CLOSE, 0, 0);
    }
}

static LRESULT CALLBACK driver_callwndproc_hook(int code, WPARAM wp, LPARAM lp) {
    if (code >= 0 && lp != 0) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lp;
        if (cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            HWND hdlg = cwp->hwnd;
            HWND htxt = g_GetDlgItem(hdlg, G_IDTEXT);
            if (htxt != NULL && g_mode_head < g_mode_tail) {
                int mode = g_mode_queue[g_mode_head++];
                g_cap_dlg = hdlg;
                g_GetWindowTextW(hdlg, g_cap_title, 127);
                g_GetWindowTextW(htxt, g_cap_body, 255);
                HWND hfocus = g_GetFocus();
                g_cap_focus_id = hfocus ? g_GetDlgCtrlID(hfocus) : 0;
                g_cap_init_ctx_id = g_GetWindowContextHelpId(hdlg);
                if (g_check_owner != NULL) {
                    g_cap_owner_disabled = !g_IsWindowEnabled(g_check_owner);
                }

                if (mode == MODE_OWNER_FULL) {
                    HWND hhelp = g_GetDlgItem(hdlg, G_IDHELP);
                    HWND hyes  = g_GetDlgItem(hdlg, G_IDYES);
                    HWND hno   = g_GetDlgItem(hdlg, G_IDNO);
                    if (hhelp && hyes && hno) {
                        /* 1. Sync child WM_HELP with initial dwContextHelpId. */
                        g_SendMessageW(hno, G_WM_HELP, 0, 0);
                        /* 2. Dynamically update context help ID. */
                        g_SetWindowContextHelpId(hdlg, 0xCAFEBABEu);
                        /* 3. Click Help button -> WM_HELP to owner, stays open. */
                        g_PostMessageW(hhelp, G_BM_CLICK, 0, 0);
                        /* 4. F1 on child button -> WM_HELP to owner, stays open. */
                        g_PostMessageW(hyes, G_WM_KEYDOWN, G_VK_F1, 1);
                        /* 5. Autorepeat F1 (bit 30 set) -> ignored. */
                        g_PostMessageW(hyes, G_WM_KEYDOWN, G_VK_F1, 0x40000001);
                        /* 6. WM_CLOSE on MB_YESNO -> ignored. */
                        g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                        /* 7. Click No -> dismisses returning IDNO. */
                        g_PostMessageW(hno, G_BM_CLICK, 0, 0);
                    }
                } else if (mode == MODE_CB_ANSI) {
                    HWND hhelp = g_GetDlgItem(hdlg, G_IDHELP);
                    HWND hok   = g_GetDlgItem(hdlg, G_IDOK);
                    if (hhelp && hok) {
                        g_PostMessageW(hhelp, G_BM_CLICK, 0, 0);
                        g_PostMessageW(hok, G_WM_KEYDOWN, G_VK_F1, 1);
                        g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                    }
                } else if (mode == MODE_NESTED_OUTER) {
                    HWND hhelp = g_GetDlgItem(hdlg, G_IDHELP);
                    if (hhelp) {
                        g_PostMessageW(hhelp, G_BM_CLICK, 0, 0);
                    }
                } else if (mode == MODE_NESTED_INNER) {
                    HWND hyes = g_GetDlgItem(hdlg, G_IDYES);
                    g_PostMessageW(hdlg, G_WM_KEYDOWN, G_VK_F1, 0);
                    if (hyes) {
                        g_PostMessageW(hyes, G_BM_CLICK, 0, 0);
                    }
                } else if (mode == MODE_END_FROM_CB) {
                    g_PostMessageW(hdlg, G_WM_KEYDOWN, G_VK_F1, 0);
                } else if (mode == MODE_BAD_CB) {
                    SetLastError(0);
                    g_SendMessageW(hdlg, G_WM_HELP, 0, 0);
                    g_cap_bad_cb_err = GetLastError();
                    HWND hok = g_GetDlgItem(hdlg, G_IDOK);
                    if (hok) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_REVOKED_EXEC_CB) {
                    g_SendMessageW(hdlg, G_WM_HELP, 0, 0);
                    DWORD old_prot = 0;
                    VirtualProtect(g_exec_stub_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot);
                    SetLastError(0);
                    g_SendMessageW(hdlg, G_WM_HELP, 0, 0);
                    g_cap_post_revoke_err = GetLastError();
                    HWND hok = g_GetDlgItem(hdlg, G_IDOK);
                    if (hok) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_DESTROY_OWNER) {
                    g_SendMessageW(hdlg, G_WM_HELP, 0, 0);
                    g_SendMessageW(hdlg, G_WM_HELP, 0, 0);
                } else if (mode == MODE_TASKMODAL_OK) {
                    HWND hok = g_GetDlgItem(hdlg, G_IDOK);
                    if (hok) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (mode == MODE_EX_OR_SHLWAPI_HELP) {
                    HWND hhelp = g_GetDlgItem(hdlg, G_IDHELP);
                    HWND hok   = g_GetDlgItem(hdlg, G_IDOK);
                    if (hhelp) g_PostMessageW(hhelp, G_BM_CLICK, 0, 0);
                    if (hok)   g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wp, lp);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE lw  = LoadLibraryW(L"shlwapi.dll");
    CHECK(k32 && u32 && lw);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(lw));

    GET(u32, fn_MessageBoxIndirectA, MessageBoxIndirectA);
    GET(u32, fn_MessageBoxIndirectW, MessageBoxIndirectW);
    GET(u32, fn_MessageBoxExA, MessageBoxExA);
    GET(u32, fn_MessageBoxExW, MessageBoxExW);
    GET(u32, fn_RegisterClassExW, RegisterClassExW);
    GET(u32, fn_UnregisterClassW, UnregisterClassW);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);
    GET(u32, fn_DefWindowProcW, DefWindowProcW);
    GET(u32, fn_IsWindow, IsWindow);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetDlgCtrlID, GetDlgCtrlID);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_GetFocus, GetFocus);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_SendMessageW, SendMessageW);
    GET(u32, fn_EndDialog, EndDialog);
    GET(u32, fn_GetWindowContextHelpId, GetWindowContextHelpId);
    GET(u32, fn_SetWindowContextHelpId, SetWindowContextHelpId);

    fn_MessageBoxIndirectW pShlwapiOrd108 =
        (fn_MessageBoxIndirectW)(void *)GetProcAddress(lw, MAKEINTRESOURCEA(108));
    CHECK(pShlwapiOrd108 != NULL);

    g_MessageBoxIndirectW    = pMessageBoxIndirectW;
    g_DefWindowProcW         = pDefWindowProcW;
    g_DestroyWindow          = pDestroyWindow;
    g_IsWindowEnabled        = pIsWindowEnabled;
    g_CallNextHookEx         = pCallNextHookEx;
    g_GetDlgItem             = pGetDlgItem;
    g_GetDlgCtrlID           = pGetDlgCtrlID;
    g_GetWindowTextW         = pGetWindowTextW;
    g_GetFocus               = pGetFocus;
    g_PostMessageW           = pPostMessageW;
    g_SendMessageW           = pSendMessageW;
    g_EndDialog              = pEndDialog;
    g_GetWindowContextHelpId = pGetWindowContextHelpId;
    g_SetWindowContextHelpId = pSetWindowContextHelpId;

    /* 1. Negative, guard-page, and headless-refusal checks (no hook installed). */
    CHECK(pMessageBoxIndirectW(NULL) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);
    CHECK(pMessageBoxIndirectA(NULL) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    G_MSGBOXPARAMSW mbw;
    memset(&mbw, 0, sizeof(mbw));
    mbw.cbSize = sizeof(mbw) - 1u;
    CHECK(pMessageBoxIndirectW(&mbw) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_PARAMETER);

    /* Struct straddling guard page -> ERROR_NOACCESS. */
    mbw.cbSize = sizeof(mbw);
    memcpy(guard - 40, &mbw, 40);
    CHECK(pMessageBoxIndirectW(guard - 40) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    /* Unreadable text/caption at guard -> ERROR_NOACCESS. */
    mbw.lpszText = (LPCWSTR)(void *)guard;
    mbw.lpszCaption = L"Cap";
    mbw.dwStyle = G_MB_OK | G_MB_HELP;
    CHECK(pMessageBoxIndirectW(&mbw) == 0);
    CHECK(GetLastError() == G_ERROR_NOACCESS);

    /* Invalid flags / unsupported styles / invalid owner. */
    mbw.lpszText = L"Body";
    mbw.dwStyle = 7u | G_MB_HELP;
    CHECK(pMessageBoxIndirectW(&mbw) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_FLAGS);

    mbw.dwStyle = G_MB_SYSTEMMODAL | G_MB_TASKMODAL | G_MB_HELP;
    CHECK(pMessageBoxIndirectW(&mbw) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_FLAGS);

    mbw.dwStyle = G_MB_DEFAULT_DESKTOP_ONLY | G_MB_HELP;
    CHECK(pMessageBoxIndirectW(&mbw) == 0);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    mbw.dwStyle = G_MB_SERVICE_NOTIFICATION | G_MB_HELP;
    CHECK(pMessageBoxIndirectW(&mbw) == 0);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    mbw.dwStyle = G_MB_USERICON | G_MB_HELP;
    CHECK(pMessageBoxIndirectW(&mbw) == 0);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    mbw.dwStyle = G_MB_OK | G_MB_HELP;
    mbw.hwndOwner = (HWND)(uintptr_t)0xDEADBEEFu;
    CHECK(pMessageBoxIndirectW(&mbw) == 0);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    /* Headless without any guest hook MUST refuse MB_HELP honestly (never auto-accept). */
    mbw.hwndOwner = NULL;
    CHECK(pMessageBoxIndirectW(&mbw) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    G_MSGBOXPARAMSA mba;
    memset(&mba, 0, sizeof(mba));
    mba.cbSize      = sizeof(mba);
    mba.lpszText    = "Ansi";
    mba.lpszCaption = "Cap";
    mba.dwStyle     = G_MB_OKCANCEL | G_MB_HELP;
    CHECK(pMessageBoxIndirectA(&mba) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    CHECK(pMessageBoxExW(NULL, L"Ex", L"Cap", G_MB_OK | G_MB_HELP, 0x0409u) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pMessageBoxExA(NULL, "Ex", "Cap", G_MB_OK | G_MB_HELP, 0x0409u) == 0);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    /* 2. Register owner class & install WH_CALLWNDPROC driver for live modal tests. */
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.lpfnWndProc   = owner_wndproc;
    wc.hInstance     = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroHelp291Owner";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND owner = pCreateWindowExW(
        0, wc.lpszClassName, L"Owner291", WS_POPUP | WS_VISIBLE,
        0, 0, 120, 40, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(owner != NULL);

    HHOOK hhk = pSetWindowsHookExW(
        G_WH_CALLWNDPROC, (void *)driver_callwndproc_hook, NULL, GetCurrentThreadId()
    );
    CHECK(hhk != NULL);

    /* 2a. Unaligned (+1) MSGBOXPARAMSW -> WM_HELP to owner via child bubble, IDHELP button, F1. */
    reset_capture();
    g_check_owner = owner;
    push_mode(MODE_OWNER_FULL);
    memset(&mbw, 0, sizeof(mbw));
    mbw.cbSize          = sizeof(mbw);
    mbw.hwndOwner       = owner;
    mbw.lpszText        = L"Wide help body";
    mbw.lpszCaption     = L"Wide help title";
    mbw.dwStyle         = G_MB_YESNO | G_MB_DEFBUTTON3 | G_MB_HELP;
    mbw.dwContextHelpId = 0x12345678u;
    mbw.dwLanguageId    = 0x0409u;
    BYTE raw_w[sizeof(G_MSGBOXPARAMSW) + 2u];
    memset(raw_w, 0xCC, sizeof(raw_w));
    memcpy(raw_w + 1, &mbw, sizeof(mbw));
    int r = pMessageBoxIndirectW(raw_w + 1);
    CHECK(r == G_IDNO);
    CHECK(raw_w[0] == 0xCC && raw_w[sizeof(raw_w) - 1u] == 0xCC);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(g_cap_focus_id == G_IDHELP);
    CHECK(g_cap_init_ctx_id == 0x12345678u);
    CHECK(wcscmp(g_cap_title, L"Wide help title") == 0);
    CHECK(wcscmp(g_cap_body, L"Wide help body") == 0);
    CHECK(g_owner_help_count == 3);
    for (int i = 0; i < 3; i++) {
        CHECK(g_owner_helps[i].cbSize == 40u);
        CHECK(g_owner_helps[i].iContextType == G_HELPINFO_WINDOW);
        CHECK(g_owner_helps[i].iCtrlId == G_IDHELP);
        CHECK(g_owner_helps[i].hwndItem == g_cap_dlg);
    }
    CHECK(g_owner_helps[0].dwContextId == 0x12345678u);
    CHECK(g_owner_helps[1].dwContextId == 0xCAFEBABEu);
    CHECK(g_owner_helps[2].dwContextId == 0xCAFEBABEu);

    /* 2b. Unaligned (+1) MSGBOXPARAMSA with guest lpfnMsgBoxCallback (owner NOT notified). */
    reset_capture();
    g_check_owner = owner;
    push_mode(MODE_CB_ANSI);
    memset(&mba, 0, sizeof(mba));
    mba.cbSize             = sizeof(mba);
    mba.hwndOwner          = owner;
    mba.lpszText           = "Ansi help body";
    mba.lpszCaption        = "Ansi help title";
    mba.dwStyle            = G_MB_OKCANCEL | G_MB_HELP;
    mba.dwContextHelpId    = 0x4242u;
    mba.lpfnMsgBoxCallback = guest_help_callback;
    mba.dwLanguageId       = 0x0409u;
    /* Place exact-fit MSGBOXPARAMSA ending right at PAGE_NOACCESS guard! */
    memcpy(guard - sizeof(mba), &mba, sizeof(mba));
    r = pMessageBoxIndirectA(guard - sizeof(mba));
    CHECK(r == G_IDCANCEL);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(wcscmp(g_cap_title, L"Ansi help title") == 0);
    CHECK(wcscmp(g_cap_body, L"Ansi help body") == 0);
    CHECK(g_owner_help_count == 0);
    CHECK(g_cb_help_count == 2);
    for (int i = 0; i < 2; i++) {
        CHECK(g_cb_helps[i].cbSize == 40u);
        CHECK(g_cb_helps[i].iContextType == G_HELPINFO_WINDOW);
        CHECK(g_cb_helps[i].iCtrlId == G_IDHELP);
        CHECK(g_cb_helps[i].hwndItem == g_cap_dlg);
        CHECK(g_cb_helps[i].dwContextId == 0x4242u);
    }

    /* 2c. Unaligned (+1) MSGBOXPARAMSA + nested modal MB_HELP + MB_DEFBUTTON4 -> IDHELP + MB_OK WM_CLOSE -> IDOK. */
    reset_capture();
    g_nested_owner = owner;
    push_mode(MODE_NESTED_OUTER);
    push_mode(MODE_NESTED_INNER);
    memset(&mba, 0, sizeof(mba));
    mba.cbSize             = sizeof(mba);
    mba.hwndOwner          = owner;
    mba.lpszText           = "Outer";
    mba.lpszCaption        = "OuterCap";
    mba.dwStyle            = G_MB_OK | G_MB_HELP;
    mba.dwContextHelpId    = 0x2222u;
    mba.lpfnMsgBoxCallback = guest_help_callback;
    BYTE raw_a[sizeof(G_MSGBOXPARAMSA) + 2u];
    memset(raw_a, 0xDD, sizeof(raw_a));
    memcpy(raw_a + 1, &mba, sizeof(mba));
    r = pMessageBoxIndirectA(raw_a + 1);
    CHECK(r == G_IDOK);
    CHECK(raw_a[0] == 0xDD && raw_a[sizeof(raw_a) - 1u] == 0xDD);
    CHECK(g_nested_result == G_IDYES);
    CHECK(g_cap_focus_id == G_IDHELP);
    CHECK(pIsWindowEnabled(owner));
    CHECK(g_cb_help_count == 1 && g_cb_helps[0].dwContextId == 0x2222u);
    CHECK(g_owner_help_count == 1 && g_owner_helps[0].dwContextId == 0x9999u);

    /* 2d. Callback calls EndDialog directly on F1 during MB_ABORTRETRYIGNORE | MB_HELP. */
    reset_capture();
    g_end_from_cb = TRUE;
    g_end_from_cb_code = G_IDRETRY;
    push_mode(MODE_END_FROM_CB);
    memset(&mbw, 0, sizeof(mbw));
    mbw.cbSize             = sizeof(mbw);
    mbw.hwndOwner          = owner;
    mbw.lpszText           = L"EndFromCb";
    mbw.lpszCaption        = L"CbCap";
    mbw.dwStyle            = G_MB_ABORTRETRYIGNORE | G_MB_HELP;
    mbw.dwContextHelpId    = 0x7777u;
    mbw.lpfnMsgBoxCallback = guest_help_callback;
    CHECK(pMessageBoxIndirectW(&mbw) == G_IDRETRY);
    CHECK(pIsWindowEnabled(owner));
    CHECK(g_cb_help_count == 1 && g_cb_helps[0].dwContextId == 0x7777u);

    /* 2e. Lifetime check: non-executable RW buffer as lpfnMsgBoxCallback safely rejected. */
    reset_capture();
    push_mode(MODE_BAD_CB);
    pages[0] = 0xC3u; /* ret, but PAGE_READWRITE (non-executable) */
    memset(&mbw, 0, sizeof(mbw));
    mbw.cbSize             = sizeof(mbw);
    mbw.hwndOwner          = owner;
    mbw.lpszText           = L"NonExecCb";
    mbw.lpszCaption        = L"Lifetime";
    mbw.dwStyle            = G_MB_OK | G_MB_HELP;
    mbw.lpfnMsgBoxCallback = (PFN_MsgBoxCallback)(void *)pages;
    CHECK(pMessageBoxIndirectW(&mbw) == G_IDOK);
    CHECK(g_cap_bad_cb_err == G_ERROR_INVALID_PARAMETER);
    CHECK(g_owner_help_count == 0);

    /* Check actual callback delivery rather than LastError after a successful SendMessageW. */
    g_exec_stub_page = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(g_exec_stub_page != NULL);
    /* mov rax, &g_exec_calls; inc dword ptr [rax]; ret */
    BYTE count_callback[] = {0x48,0xb8,0,0,0,0,0,0,0,0,0xff,0x00,0xc3};
    uintptr_t counter = (uintptr_t)&g_exec_calls;
    memcpy(count_callback + 2, &counter, sizeof(counter));
    memcpy(g_exec_stub_page, count_callback, sizeof(count_callback));
    CHECK(VirtualProtect(g_exec_stub_page, PAGE_STRIDE, PAGE_EXECUTE_READ, &old_prot));
    reset_capture();
    push_mode(MODE_REVOKED_EXEC_CB);
    memset(&mbw, 0, sizeof(mbw));
    mbw.cbSize             = sizeof(mbw);
    mbw.hwndOwner          = owner;
    mbw.lpszText           = L"RevokeCb";
    mbw.lpszCaption        = L"Lifetime";
    mbw.dwStyle            = G_MB_OK | G_MB_HELP;
    mbw.lpfnMsgBoxCallback = (PFN_MsgBoxCallback)(void *)g_exec_stub_page;
    CHECK(pMessageBoxIndirectW(&mbw) == G_IDOK);
    CHECK(g_exec_calls == 1);
    CHECK(g_cap_post_revoke_err == G_ERROR_INVALID_PARAMETER);
    CHECK(VirtualFree(g_exec_stub_page, 0u, MEM_RELEASE));
    g_exec_stub_page = NULL;

    /* 2g. MB_TASKMODAL with NULL owner disables/restores top-level window. */
    reset_capture();
    g_check_owner = owner;
    push_mode(MODE_TASKMODAL_OK);
    memset(&mbw, 0, sizeof(mbw));
    mbw.cbSize      = sizeof(mbw);
    mbw.lpszText    = L"TaskModal";
    mbw.lpszCaption = L"TM";
    mbw.dwStyle     = G_MB_OK | G_MB_HELP | G_MB_TASKMODAL;
    CHECK(pMessageBoxIndirectW(&mbw) == G_IDOK);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));

    /* 2h. MessageBoxExW and shlwapi.dll ordinal #108 with MB_HELP. */
    reset_capture();
    push_mode(MODE_EX_OR_SHLWAPI_HELP);
    CHECK(pMessageBoxExW(owner, L"ExBody", L"ExCap", G_MB_OK | G_MB_HELP, 0x0409u) == G_IDOK);
    CHECK(g_owner_help_count == 1 && g_owner_helps[0].dwContextId == 0u);

    reset_capture();
    push_mode(MODE_EX_OR_SHLWAPI_HELP);
    memset(&mbw, 0, sizeof(mbw));
    mbw.cbSize          = sizeof(mbw);
    mbw.hwndOwner       = owner;
    mbw.lpszText        = L"Ord108";
    mbw.lpszCaption     = L"Shlwapi";
    mbw.dwStyle         = G_MB_OK | G_MB_HELP;
    mbw.dwContextHelpId = 0x108u;
    CHECK(pShlwapiOrd108(&mbw) == G_IDOK);
    CHECK(g_owner_help_count == 1 && g_owner_helps[0].dwContextId == 0x108u);

    /* 2i. Lifetime check: owner destroyed inside first WM_HELP -> second WM_HELP safely no-ops. */
    reset_capture();
    g_destroy_owner_on_help = TRUE;
    push_mode(MODE_DESTROY_OWNER);
    memset(&mbw, 0, sizeof(mbw));
    mbw.cbSize          = sizeof(mbw);
    mbw.hwndOwner       = owner;
    mbw.lpszText        = L"DestroyOwner";
    mbw.lpszCaption     = L"Lifetime";
    mbw.dwStyle         = G_MB_OK | G_MB_HELP;
    mbw.dwContextHelpId = 0x5555u;
    CHECK(pMessageBoxIndirectW(&mbw) == 0);
    CHECK(g_cap_dlg != NULL && !pIsWindow(g_cap_dlg));
    CHECK(!pIsWindow(owner));
    CHECK(g_owner_help_count == 1 && g_owner_helps[0].dwContextId == 0x5555u);

    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(lw));
    CHECK(FreeLibrary(u32));
    puts("PASS zero_help291");
    return 0;
}
