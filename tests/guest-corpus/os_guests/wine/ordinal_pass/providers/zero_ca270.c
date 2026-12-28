// Dynamic Win64 guest test for cryptui.dll!CryptUIDlgSelectCA (ca270).
//
// Exercises:
//   - Named and Wine 12 ordinal (#4) resolution in builtin cryptui.dll
//   - Verified 72-byte (0x48) CRYPTUI_SELECT_CA_STRUCT & 24-byte (0x18)
//     CRYPTUI_CA_CONTEXT Win64 ABI layouts + LocalAlloc/CryptUIDlgFreeCAContext
//     ownership round-trip (returned dwSize == 0 per retail RVA 0x30979)
//   - Negative, AD-boundary, headless-refusal, and 0x4000 PAGE_NOACCESS guard cases:
//       * NULL struct, truncated struct, short 4-byte wrong dwSize at guard
//       * dwFlags == 0 with cCAContext == 0 -> E_INVALIDARG
//       * AD-only (dwFlags & 1, cCAContext == 0) -> ERROR_NOT_SUPPORTED (no AD)
//       * invalid hwndParent, invalid/NULL/guard rgpCAContext & element dwSize,
//         guard-page & unterminated UTF-16 strings, non-executable callback
//       * headless without guest hook fails honestly with
//         ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION (1459) (zero auto-acceptance)
//   - Positive interactive modal CA selection via real guest WH_CALLWNDPROC hook
//     and USER32 controls (prompt 0x042c, ListBox 0x042d, IDOK=1, IDCANCEL=2):
//       * custom title/prompt, owner disable/re-enable, LB_SETCURSEL + BM_CLICK(IDOK)
//       * guest pSelectCACallback filtering, pvCallbackData, case-insensitive
//         deduplication, *pfInitialSelected pre-selection, NULL machine omission,
//         LBN_DBLCLK acceptance, and FROM_NETWORK fallback with explicit local CAs
//       * IDCANCEL & WM_CLOSE -> NULL with LastError == 0
//       * empty filtered list & cleared selection disable IDOK and reject OK
//       * NULL pwszCAName with valid pwszCAMachineName
//       * odd (+1) unaligned structs/arrays + exact-fit strings at guard page
//       * callback destroying hwndParent caught before modal UI opens
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                              0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define G_E_INVALIDARG                           0x80070057u
#define G_ERROR_NOT_SUPPORTED                    50u
#define G_ERROR_INVALID_WINDOW_HANDLE            1400u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION  1459u

#define G_CRYPTUI_DLG_SELECT_CA_FROM_NETWORK     0x00000001u

#define G_WH_CALLWNDPROC                         4
#define G_WM_CLOSE                               0x0010u
#define G_WM_SHOWWINDOW                          0x0018u
#define G_WM_COMMAND                             0x0111u
#define G_BM_CLICK                               0x00F5u

#define G_LB_SETCURSEL                           0x0186u
#define G_LB_GETCURSEL                           0x0188u
#define G_LB_GETTEXT                             0x0189u
#define G_LB_GETTEXTLEN                          0x018Au
#define G_LB_GETCOUNT                            0x018Bu
#define G_LB_GETITEMDATA                         0x0199u
#define G_LBN_SELCHANGE                          1u
#define G_LBN_DBLCLK                             2u

#define G_IDC_SELECT_CA_PROMPT                   0x042C
#define G_IDC_SELECT_CA_LIST                     0x042D

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT size");

typedef struct {
    DWORD  dwSize;
    DWORD  _pad0;
    LPWSTR pwszCAName;
    LPWSTR pwszCAMachineName;
} G_CA_CONTEXT;

_Static_assert(sizeof(G_CA_CONTEXT) == 0x18, "CRYPTUI_CA_CONTEXT size");

typedef struct {
    DWORD               dwSize;
    DWORD               _pad0;
    HWND                hwndParent;
    DWORD               dwFlags;
    DWORD               _pad1;
    LPCWSTR             wszTitle;
    LPCWSTR             wszDisplayString;
    DWORD               cCAContext;
    DWORD               _pad2;
    const G_CA_CONTEXT **rgpCAContext;
    uintptr_t           pSelectCACallback;
    uintptr_t           pvCallbackData;
} G_SELECT_CA_STRUCT;

_Static_assert(sizeof(G_SELECT_CA_STRUCT) == 0x48, "CRYPTUI_SELECT_CA_STRUCT size");

typedef const G_CA_CONTEXT *(WINAPI *fn_CryptUIDlgSelectCA)(const void *);
typedef BOOL (WINAPI *fn_CryptUIDlgFreeCAContext)(const void *);

typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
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

static fn_CallNextHookEx  g_CallNextHookEx  = NULL;
static fn_GetDlgItem      g_GetDlgItem      = NULL;
static fn_GetWindowTextW  g_GetWindowTextW  = NULL;
static fn_SendMessageW    g_SendMessageW    = NULL;
static fn_PostMessageW    g_PostMessageW    = NULL;
static fn_IsWindowEnabled g_IsWindowEnabled = NULL;
static fn_DestroyWindow   g_DestroyWindow   = NULL;

enum {
    ACT_SELECT_AND_OK = 0,
    ACT_DBLCLK_CUR    = 1,
    ACT_OK_CUR        = 2,
    ACT_CANCEL        = 3,
    ACT_CLOSE         = 4,
    ACT_EMPTY_OK_CANCEL = 5,
    ACT_CLEAR_OK_CANCEL = 6
};

static volatile BOOL g_hook_armed        = FALSE;
static volatile BOOL g_hook_fired        = FALSE;
static int           g_hook_action       = ACT_OK_CUR;
static int           g_hook_select_idx   = 0;
static HWND          g_hook_owner_check  = NULL;

static BOOL          g_cap_owner_disabled = FALSE;
static BOOL          g_cap_ok_enabled     = FALSE;
static int           g_cap_count          = -1;
static int           g_cap_init_sel       = -1;
static intptr_t      g_cap_item_data[8];
static WCHAR         g_cap_title[256];
static WCHAR         g_cap_prompt[256];
static WCHAR         g_cap_items[8][256];

static void arm_hook(int action, int select_idx, HWND owner_check) {
    g_hook_fired         = FALSE;
    g_hook_action        = action;
    g_hook_select_idx    = select_idx;
    g_hook_owner_check   = owner_check;
    g_cap_owner_disabled = FALSE;
    g_cap_ok_enabled     = FALSE;
    g_cap_count          = -1;
    g_cap_init_sel       = -1;
    g_cap_title[0]       = 0;
    g_cap_prompt[0]      = 0;
    for (int i = 0; i < 8; i++) {
        g_cap_item_data[i] = -1;
        g_cap_items[i][0]  = 0;
    }
    g_hook_armed         = TRUE;
}

static LRESULT CALLBACK guest_select_ca_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_hook_armed && !g_hook_fired) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;
        if (cwp->message == G_WM_SHOWWINDOW && cwp->wParam != 0u) {
            HWND hdlg = cwp->hwnd;
            HWND hlist = g_GetDlgItem(hdlg, G_IDC_SELECT_CA_LIST);
            if (hlist != NULL) {
                g_hook_fired = TRUE;
                g_GetWindowTextW(hdlg, g_cap_title, 255);
                HWND hprompt = g_GetDlgItem(hdlg, G_IDC_SELECT_CA_PROMPT);
                if (hprompt != NULL) {
                    g_GetWindowTextW(hprompt, g_cap_prompt, 255);
                }
                g_cap_count = (int)g_SendMessageW(hlist, G_LB_GETCOUNT, 0, 0);
                g_cap_init_sel = (int)g_SendMessageW(hlist, G_LB_GETCURSEL, 0, 0);
                for (int i = 0; i < g_cap_count && i < 8; i++) {
                    LRESULT len = g_SendMessageW(hlist, G_LB_GETTEXTLEN, (WPARAM)i, 0);
                    if (len > 0 && len < 255) {
                        g_SendMessageW(hlist, G_LB_GETTEXT, (WPARAM)i, (LPARAM)g_cap_items[i]);
                    }
                    g_cap_item_data[i] = (intptr_t)g_SendMessageW(hlist, G_LB_GETITEMDATA, (WPARAM)i, 0);
                }
                HWND hok = g_GetDlgItem(hdlg, IDOK);
                HWND hcancel = g_GetDlgItem(hdlg, IDCANCEL);
                g_cap_ok_enabled = (hok != NULL && g_IsWindowEnabled(hok));
                if (g_hook_owner_check != NULL) {
                    g_cap_owner_disabled = !g_IsWindowEnabled(g_hook_owner_check);
                }

                if (g_hook_action == ACT_SELECT_AND_OK) {
                    g_SendMessageW(hlist, G_LB_SETCURSEL, (WPARAM)g_hook_select_idx, 0);
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_DBLCLK_CUR) {
                    WPARAM wp = ((WPARAM)G_LBN_DBLCLK << 16) | (WPARAM)G_IDC_SELECT_CA_LIST;
                    g_PostMessageW(hdlg, G_WM_COMMAND, wp, (LPARAM)hlist);
                } else if (g_hook_action == ACT_OK_CUR) {
                    if (hok != NULL) g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_CANCEL) {
                    if (hcancel != NULL) g_PostMessageW(hcancel, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_CLOSE) {
                    g_PostMessageW(hdlg, G_WM_CLOSE, 0, 0);
                } else if (g_hook_action == ACT_EMPTY_OK_CANCEL) {
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDOK, 0);
                    if (hcancel != NULL) g_PostMessageW(hcancel, G_BM_CLICK, 0, 0);
                } else if (g_hook_action == ACT_CLEAR_OK_CANCEL) {
                    g_SendMessageW(hlist, G_LB_SETCURSEL, (WPARAM)(uintptr_t)-1, 0);
                    WPARAM wp = ((WPARAM)G_LBN_SELCHANGE << 16) | (WPARAM)G_IDC_SELECT_CA_LIST;
                    g_SendMessageW(hdlg, G_WM_COMMAND, wp, (LPARAM)hlist);
                    g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDOK, 0);
                    if (hcancel != NULL) g_PostMessageW(hcancel, G_BM_CLICK, 0, 0);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

static DWORD     g_cb_calls   = 0;
static DWORD     g_cb_bad_sz  = 0;
static uintptr_t g_cb_cookie  = 0;

static BOOL WINAPI guest_filter_cb(const G_CA_CONTEXT *pCA, BOOL *pfInitialSelected, void *pvData) {
    g_cb_calls++;
    g_cb_cookie = (uintptr_t)pvData;
    if (!pCA || pCA->dwSize != sizeof(G_CA_CONTEXT)) {
        g_cb_bad_sz++;
        return FALSE;
    }
    if (pCA->pwszCAName && wcscmp(pCA->pwszCAName, L"BlockedCA") == 0) {
        return FALSE;
    }
    if (pCA->pwszCAName && wcscmp(pCA->pwszCAName, L"PreferredCA") == 0) {
        if (pfInitialSelected) *pfInitialSelected = TRUE;
    }
    return TRUE;
}

static BOOL WINAPI guest_reject_all_cb(const G_CA_CONTEXT *pCA, BOOL *pfInitialSelected, void *pvData) {
    (void)pCA;
    (void)pfInitialSelected;
    (void)pvData;
    return FALSE;
}

static BOOL WINAPI guest_destroy_owner_cb(const G_CA_CONTEXT *pCA, BOOL *pfInitialSelected, void *pvData) {
    (void)pCA;
    (void)pfInitialSelected;
    if (pvData != NULL) {
        g_DestroyWindow((HWND)pvData);
    }
    return TRUE;
}

int main(void) {
    HMODULE k32     = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32     = LoadLibraryW(L"user32.dll");
    HMODULE cryptui = LoadLibraryW(L"cryptui.dll");
    CHECK(k32 != NULL && u32 != NULL && cryptui != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(cryptui));

    /* Resolve CryptUIDlgSelectCA by name AND Wine 12 ordinal #4, plus CryptUIDlgFreeCAContext (#3). */
    GET(cryptui, fn_CryptUIDlgSelectCA, CryptUIDlgSelectCA);
    GET(cryptui, fn_CryptUIDlgFreeCAContext, CryptUIDlgFreeCAContext);
    CHECK((void *)pCryptUIDlgSelectCA == (void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(4)));
    CHECK((void *)pCryptUIDlgFreeCAContext == (void *)GetProcAddress(cryptui, MAKEINTRESOURCEA(3)));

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

    g_CallNextHookEx  = pCallNextHookEx;
    g_GetDlgItem      = pGetDlgItem;
    g_GetWindowTextW  = pGetWindowTextW;
    g_SendMessageW    = pSendMessageW;
    g_PostMessageW    = pPostMessageW;
    g_IsWindowEnabled = pIsWindowEnabled;
    g_DestroyWindow   = pDestroyWindow;

    /* --------------------------------------------------------------------- */
    /* 1. Negative, AD-boundary, guard-page, and headless-refusal cases      */
    /* --------------------------------------------------------------------- */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    SetLastError(0u);
    CHECK(pCryptUIDlgSelectCA(NULL) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);

    /* Short 4-byte wrong dwSize right before PAGE_NOACCESS guard (no over-read). */
    DWORD *short_sz = (DWORD *)(void *)(guard - 4);
    *short_sz = 0x10u;
    CHECK(pCryptUIDlgSelectCA(short_sz) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);

    /* Valid dwSize=0x48 truncated into PAGE_NOACCESS guard. */
    DWORD *trunc_hdr = (DWORD *)(void *)(guard - 0x20);
    *trunc_hdr = (DWORD)sizeof(G_SELECT_CA_STRUCT);
    CHECK(pCryptUIDlgSelectCA(trunc_hdr) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);

    /* dwFlags == 0 with cCAContext == 0 -> E_INVALIDARG. */
    G_SELECT_CA_STRUCT req;
    memset(&req, 0, sizeof(req));
    req.dwSize = (DWORD)sizeof(req);
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);

    /* AD-only (dwFlags & 1, cCAContext == 0) -> ERROR_NOT_SUPPORTED (no AD). */
    req.dwFlags = G_CRYPTUI_DLG_SELECT_CA_FROM_NETWORK;
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_ERROR_NOT_SUPPORTED);

    WCHAR ca0_name[] = L"RootCA";
    WCHAR ca0_mach[] = L"root.local";
    WCHAR ca1_name[] = L"IssuingCA";
    WCHAR ca1_mach[] = L"issuing.local";
    G_CA_CONTEXT ca0 = { (DWORD)sizeof(G_CA_CONTEXT), 0u, ca0_name, ca0_mach };
    G_CA_CONTEXT ca1 = { (DWORD)sizeof(G_CA_CONTEXT), 0u, ca1_name, ca1_mach };
    const G_CA_CONTEXT *ca_list[2] = { &ca0, &ca1 };

    /* Invalid hwndParent -> ERROR_INVALID_WINDOW_HANDLE. */
    memset(&req, 0, sizeof(req));
    req.dwSize = (DWORD)sizeof(req);
    req.hwndParent = (HWND)(uintptr_t)0xDEADBEEFu;
    req.cCAContext = 1u;
    req.rgpCAContext = ca_list;
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    /* Invalid rgpCAContext (NULL / guard / excessive count). */
    req.hwndParent = NULL;
    req.rgpCAContext = NULL;
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);

    req.rgpCAContext = (const G_CA_CONTEXT **)(void *)guard;
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);

    req.cCAContext = 0x1001u;
    req.rgpCAContext = ca_list;
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);

    /* NULL element pointer & short wrong-dwSize element at guard page. */
    const G_CA_CONTEXT *bad_elems[1] = { NULL };
    req.cCAContext = 1u;
    req.rgpCAContext = bad_elems;
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);

    bad_elems[0] = (const G_CA_CONTEXT *)(void *)short_sz;
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);

    /* Guard-page wszTitle, wszDisplayString, unterminated pwszCAName, guard pwszCAMachineName. */
    req.rgpCAContext = ca_list;
    req.wszTitle = (LPCWSTR)(void *)guard;
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);

    req.wszTitle = NULL;
    req.wszDisplayString = (LPCWSTR)(void *)guard;
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);
    req.wszDisplayString = NULL;

    WCHAR *unterm = (WCHAR *)(void *)(guard - 6);
    unterm[0] = L'A';
    unterm[1] = L'B';
    unterm[2] = L'C';
    G_CA_CONTEXT ca_bad_name = { (DWORD)sizeof(G_CA_CONTEXT), 0u, unterm, ca0_mach };
    bad_elems[0] = &ca_bad_name;
    req.rgpCAContext = bad_elems;
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);

    G_CA_CONTEXT ca_bad_mach = { (DWORD)sizeof(G_CA_CONTEXT), 0u, ca0_name, (LPWSTR)(void *)guard };
    bad_elems[0] = &ca_bad_mach;
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);

    /* Non-executable callback pointer -> E_INVALIDARG. */
    BYTE nonexec_byte = 0x90;
    req.rgpCAContext = ca_list;
    req.pSelectCACallback = (uintptr_t)&nonexec_byte;
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_E_INVALIDARG);
    req.pSelectCACallback = 0u;

    /* Headless without active guest hook MUST refuse with ERROR_REQUIRES_INTERACTIVE_WINSTATION. */
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    /* --------------------------------------------------------------------- */
    /* 2. Positive interactive modal dialog tests via real WH_CALLWNDPROC    */
    /* --------------------------------------------------------------------- */
    HWND owner = pCreateWindowExW(
        0, L"Static", L"CA Owner Window", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(owner != NULL);

    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)guest_select_ca_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    /* 2a. Explicit local CAs, custom title/prompt, select index 1 + IDOK, verify ownership & free. */
    memset(&req, 0, sizeof(req));
    req.dwSize = (DWORD)sizeof(req);
    req.hwndParent = owner;
    req.wszTitle = L"Pick Local CA";
    req.wszDisplayString = L"Choose a local CA:";
    req.cCAContext = 2u;
    req.rgpCAContext = ca_list;

    arm_hook(ACT_SELECT_AND_OK, 1, owner);
    const G_CA_CONTEXT *sel = pCryptUIDlgSelectCA(&req);
    g_hook_armed = FALSE;
    CHECK(sel != NULL);
    CHECK(GetLastError() == 0u);
    CHECK(g_hook_fired && g_cap_ok_enabled && g_cap_owner_disabled);
    CHECK(pIsWindowEnabled(owner));
    CHECK(wcscmp(g_cap_title, L"Pick Local CA") == 0);
    CHECK(wcscmp(g_cap_prompt, L"Choose a local CA:") == 0);
    CHECK(g_cap_count == 2 && g_cap_init_sel == 0);
    CHECK(wcscmp(g_cap_items[0], L"RootCA\troot.local") == 0);
    CHECK(wcscmp(g_cap_items[1], L"IssuingCA\tissuing.local") == 0);
    CHECK(g_cap_item_data[0] == 0 && g_cap_item_data[1] == 1);

    CHECK(sel->dwSize == 0u);
    CHECK(sel->pwszCAName != NULL && wcscmp(sel->pwszCAName, L"IssuingCA") == 0);
    CHECK(sel->pwszCAMachineName != NULL && wcscmp(sel->pwszCAMachineName, L"issuing.local") == 0);
    CHECK(LocalSize((HLOCAL)sel) >= sizeof(G_CA_CONTEXT));
    CHECK(LocalSize((HLOCAL)sel->pwszCAName) > 0u);
    CHECK(LocalSize((HLOCAL)sel->pwszCAMachineName) > 0u);

    LPWSTR saved_name = sel->pwszCAName;
    LPWSTR saved_mach = sel->pwszCAMachineName;
    CHECK(pCryptUIDlgFreeCAContext(sel));
    CHECK(LocalSize((HLOCAL)sel) == 0u);
    CHECK(LocalSize((HLOCAL)saved_name) == 0u);
    CHECK(LocalSize((HLOCAL)saved_mach) == 0u);

    /* 2b. Filter callback, case-insensitive dedup, NULL machine omission, pre-select,
     *     LBN_DBLCLK accept, and CRYPTUI_DLG_SELECT_CA_FROM_NETWORK local fallback. */
    WCHAR blk_name[]  = L"BlockedCA";
    WCHAR blk_mach[]  = L"blocked.local";
    WCHAR dup_name[]  = L"rootca";
    WCHAR dup_mach[]  = L"ROOT.LOCAL";
    WCHAR nom_name[]  = L"NoMachineCA";
    WCHAR pref_name[] = L"PreferredCA";
    WCHAR pref_mach[] = L"pref.local";
    G_CA_CONTEXT ca_blk  = { 0x18u, 0u, blk_name,  blk_mach };
    G_CA_CONTEXT ca_dup  = { 0x18u, 0u, dup_name,  dup_mach };
    G_CA_CONTEXT ca_nom  = { 0x18u, 0u, nom_name,  NULL };
    G_CA_CONTEXT ca_pref = { 0x18u, 0u, pref_name, pref_mach };
    const G_CA_CONTEXT *filter_list[5] = { &ca_blk, &ca0, &ca_dup, &ca_nom, &ca_pref };

    g_cb_calls  = 0u;
    g_cb_bad_sz = 0u;
    g_cb_cookie = 0u;

    memset(&req, 0, sizeof(req));
    req.dwSize = (DWORD)sizeof(req);
    req.dwFlags = G_CRYPTUI_DLG_SELECT_CA_FROM_NETWORK;
    req.cCAContext = 5u;
    req.rgpCAContext = filter_list;
    req.pSelectCACallback = (uintptr_t)(void *)guest_filter_cb;
    req.pvCallbackData = (uintptr_t)0xCAFE1234u;

    arm_hook(ACT_DBLCLK_CUR, 0, NULL);
    sel = pCryptUIDlgSelectCA(&req);
    g_hook_armed = FALSE;
    CHECK(sel != NULL);
    CHECK(GetLastError() == 0u);
    CHECK(g_cb_calls == 5u && g_cb_bad_sz == 0u && g_cb_cookie == (uintptr_t)0xCAFE1234u);
    CHECK(g_hook_fired && g_cap_count == 2 && g_cap_init_sel == 1);
    CHECK(wcscmp(g_cap_title, L"Select Certification Authority") == 0);
    CHECK(wcscmp(g_cap_items[0], L"RootCA\troot.local") == 0);
    CHECK(wcscmp(g_cap_items[1], L"PreferredCA\tpref.local") == 0);
    CHECK(sel->dwSize == 0u);
    CHECK(sel->pwszCAName != NULL && wcscmp(sel->pwszCAName, L"PreferredCA") == 0);
    CHECK(sel->pwszCAMachineName != NULL && wcscmp(sel->pwszCAMachineName, L"pref.local") == 0);
    CHECK(pCryptUIDlgFreeCAContext(sel));

    /* 2c. Cancel & WM_CLOSE return NULL with LastError == 0. */
    memset(&req, 0, sizeof(req));
    req.dwSize = (DWORD)sizeof(req);
    req.cCAContext = 2u;
    req.rgpCAContext = ca_list;

    SetLastError(ERROR_ACCESS_DENIED);
    arm_hook(ACT_CANCEL, 0, NULL);
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    g_hook_armed = FALSE;
    CHECK(g_hook_fired && GetLastError() == 0u);

    SetLastError(ERROR_ACCESS_DENIED);
    arm_hook(ACT_CLOSE, 0, NULL);
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    g_hook_armed = FALSE;
    CHECK(g_hook_fired && GetLastError() == 0u);

    /* 2d. All entries filtered out disables IDOK and rejects OK until cancelled. */
    req.pSelectCACallback = (uintptr_t)(void *)guest_reject_all_cb;
    arm_hook(ACT_EMPTY_OK_CANCEL, 0, NULL);
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    g_hook_armed = FALSE;
    CHECK(g_hook_fired && g_cap_count == 0 && !g_cap_ok_enabled && GetLastError() == 0u);
    req.pSelectCACallback = 0u;

    /* 2e. Clearing selection disables IDOK and rejects OK until cancelled. */
    arm_hook(ACT_CLEAR_OK_CANCEL, 0, NULL);
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    g_hook_armed = FALSE;
    CHECK(g_hook_fired && GetLastError() == 0u);

    /* 2f. NULL pwszCAName with valid pwszCAMachineName succeeds & frees cleanly. */
    WCHAR anon_mach[] = L"anon.local";
    G_CA_CONTEXT ca_anon = { 0x18u, 0u, NULL, anon_mach };
    const G_CA_CONTEXT *anon_list[1] = { &ca_anon };
    req.cCAContext = 1u;
    req.rgpCAContext = anon_list;
    arm_hook(ACT_OK_CUR, 0, NULL);
    sel = pCryptUIDlgSelectCA(&req);
    g_hook_armed = FALSE;
    CHECK(sel != NULL && g_hook_fired);
    CHECK(wcscmp(g_cap_items[0], L"\tanon.local") == 0);
    CHECK(sel->pwszCAName == NULL);
    CHECK(sel->pwszCAMachineName != NULL && wcscmp(sel->pwszCAMachineName, L"anon.local") == 0);
    CHECK(pCryptUIDlgFreeCAContext(sel));

    /* 2g. Odd (+1) unaligned structs/pointer array + exact-fit strings ending at guard page. */
    WCHAR *exact_name = (WCHAR *)(void *)(guard - 10);
    exact_name[0] = L'O'; exact_name[1] = L'd'; exact_name[2] = L'd'; exact_name[3] = L'N'; exact_name[4] = 0;
    WCHAR *exact_mach = (WCHAR *)(void *)(guard - 20);
    exact_mach[0] = L'O'; exact_mach[1] = L'd'; exact_mach[2] = L'd'; exact_mach[3] = L'M'; exact_mach[4] = 0;

    BYTE raw_ca[0x18 + 4];
    BYTE raw_arr[16];
    BYTE raw_req[0x48 + 4];
    memset(raw_ca, 0xAA, sizeof(raw_ca));
    memset(raw_arr, 0xBB, sizeof(raw_arr));
    memset(raw_req, 0xCC, sizeof(raw_req));

    G_CA_CONTEXT tmp_ca = { 0x18u, 0u, exact_name, exact_mach };
    memcpy(raw_ca + 1, &tmp_ca, sizeof(tmp_ca));
    const G_CA_CONTEXT *odd_ca_ptr = (const G_CA_CONTEXT *)(void *)(raw_ca + 1);
    memcpy(raw_arr + 1, &odd_ca_ptr, sizeof(odd_ca_ptr));

    G_SELECT_CA_STRUCT tmp_req;
    memset(&tmp_req, 0, sizeof(tmp_req));
    tmp_req.dwSize = (DWORD)sizeof(tmp_req);
    tmp_req.wszTitle = exact_name;
    tmp_req.wszDisplayString = exact_mach;
    tmp_req.cCAContext = 1u;
    tmp_req.rgpCAContext = (const G_CA_CONTEXT **)(void *)(raw_arr + 1);
    memcpy(raw_req + 1, &tmp_req, sizeof(tmp_req));

    arm_hook(ACT_OK_CUR, 0, NULL);
    sel = pCryptUIDlgSelectCA(raw_req + 1);
    g_hook_armed = FALSE;
    CHECK(sel != NULL && g_hook_fired);
    CHECK(raw_ca[0] == 0xAA && raw_arr[0] == 0xBB && raw_req[0] == 0xCC);
    CHECK(wcscmp(g_cap_title, L"OddN") == 0);
    CHECK(wcscmp(g_cap_prompt, L"OddM") == 0);
    CHECK(sel->pwszCAName != NULL && wcscmp(sel->pwszCAName, L"OddN") == 0);
    CHECK(sel->pwszCAMachineName != NULL && wcscmp(sel->pwszCAMachineName, L"OddM") == 0);
    CHECK(pCryptUIDlgFreeCAContext(sel));

    /* 2h. Filter callback destroying hwndParent is caught before opening modal dialog. */
    HWND doomed = pCreateWindowExW(
        0, L"Static", L"Doomed", WS_POPUP,
        0, 0, 80, 30, NULL, NULL, NULL, NULL
    );
    CHECK(doomed != NULL);
    memset(&req, 0, sizeof(req));
    req.dwSize = (DWORD)sizeof(req);
    req.hwndParent = doomed;
    req.cCAContext = 1u;
    req.rgpCAContext = ca_list;
    req.pSelectCACallback = (uintptr_t)(void *)guest_destroy_owner_cb;
    req.pvCallbackData = (uintptr_t)doomed;
    arm_hook(ACT_CANCEL, 0, NULL);
    CHECK(pCryptUIDlgSelectCA(&req) == NULL);
    g_hook_armed = FALSE;
    CHECK(!g_hook_fired && GetLastError() == G_ERROR_INVALID_WINDOW_HANDLE);

    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(cryptui));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_ca270");
    return 0;
}
