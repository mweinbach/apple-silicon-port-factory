// Dynamic Win64 guest test for mpr.dll ordinal #4 (profile614).
//
// Verified against retail AMD64 mpr.dll (ordinal #4, RVA 0x128c0) and
// mprext.dll (ordinal #4 worker, RVA 0x1810, PDB mangled signature
// void(HWND, LPCWSTR, LPCWSTR, LPCWSTR, DWORD)):
//   - Wine 12 dlls/mpr/mpr.spec slot #4 is ordinal-only (no public name).
//   - Formats local drive, UNC remote path, provider, and error text into a
//     real modal OK-only warning dialog with static text control 0xFFFF:
//       * Standard Win32 error (e.g., ERROR_ACCESS_DENIED -> "Access is denied")
//       * ERROR_EXTENDED_ERROR (1208) -> WNetGetLastErrorW text & provider
//       * ERROR_CANCELLED (1223) -> cancelled message text
//       * NULL/empty local, remote, or provider accepted without crashing
//   - Headless invocation without an interactive window station or same-thread
//     hook driver fails honestly with ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION (1459).
//
// Exercises:
//   - Ordinal-only (#4) resolution in builtin mpr.dll (no synthetic public name)
//   - Guard-page (0x4000 PAGE_NOACCESS), unterminated straddle, low bad pointer,
//     and invalid owner rejection without hanging or crashing
//   - Headless refusal (1459) without hook for ownerless and owned calls
//   - Same-thread WH_CALLWNDPROC observation of static control 0xFFFF and IDOK
//     dismissal (BM_CLICK and WM_COMMAND) across ownerless, owned (disable /
//     re-enable), odd (+1) unaligned UTF-16 strings with sentinel bytes,
//     exact-fit guard-boundary strings, NULL/empty strings, ERROR_EXTENDED_ERROR,
//     and ERROR_CANCELLED, using synthetic non-sensitive strings only.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                             0x4000u
#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define G_ERROR_ACCESS_DENIED                   5u
#define G_ERROR_INVALID_HANDLE                  6u
#define G_ERROR_INVALID_PARAMETER               87u
#define G_ERROR_INVALID_ADDRESS                 487u
#define G_ERROR_NOACCESS                        998u
#define G_ERROR_EXTENDED_ERROR                  1208u
#define G_ERROR_CANCELLED                       1223u
#define G_ERROR_INVALID_WINDOW_HANDLE           1400u
#define G_ERROR_REQUIRES_INTERACTIVE_WINSTATION 1459u

#define G_WH_CALLWNDPROC                        4
#define G_WM_WINDOWPOSCHANGED                   0x0047u
#define G_WM_COMMAND                            0x0111u
#define G_BM_CLICK                              0x00F5u
#define G_IDTEXT_STATIC                         0xFFFF

typedef struct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad0;
    HWND   hwnd;
} G_CWPSTRUCT;

_Static_assert(sizeof(G_CWPSTRUCT) == 32, "CWPSTRUCT size");

typedef void    (WINAPI *fn_mpr_ord4)(HWND, LPCWSTR, LPCWSTR, LPCWSTR, DWORD);
typedef void    (WINAPI *fn_WNetSetLastErrorW)(DWORD, LPCWSTR, LPCWSTR);

typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef int     (WINAPI *fn_GetClassNameW)(HWND, LPWSTR, int);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef BOOL    (WINAPI *fn_IsWindowVisible)(HWND);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);

static fn_CallNextHookEx  g_CallNextHookEx  = NULL;
static fn_GetDlgItem      g_GetDlgItem      = NULL;
static fn_GetWindowTextW  g_GetWindowTextW  = NULL;
static fn_GetClassNameW   g_GetClassNameW   = NULL;
static fn_PostMessageW    g_PostMessageW    = NULL;
static fn_IsWindowEnabled g_IsWindowEnabled = NULL;
static fn_IsWindowVisible g_IsWindowVisible = NULL;

enum {
    MODE_IDLE       = 0,
    MODE_CLICK_OK   = 1,
    MODE_COMMAND_OK = 2
};

static volatile int  g_mode                = MODE_IDLE;
static volatile BOOL g_fired               = FALSE;
static int           g_fire_count          = 0;
static int           g_unexpected_dialogs  = 0;
static HWND          g_last_unexpected_dlg = NULL;
static HWND          g_owner_hwnd          = NULL;
static HWND          g_owner_check         = NULL;

static BOOL          g_cap_owner_disabled  = FALSE;
static BOOL          g_cap_has_static      = FALSE;
static BOOL          g_cap_ok_visible      = FALSE;
static BOOL          g_cap_ok_enabled      = FALSE;
static BOOL          g_cap_has_cancel      = FALSE;
static WCHAR         g_cap_title[128];
static WCHAR         g_cap_static_cls[32];
static WCHAR         g_cap_msg[1024];

static BOOL is_bad_ptr_err(DWORD gle) {
    return gle == G_ERROR_NOACCESS ||
           gle == G_ERROR_INVALID_ADDRESS ||
           gle == G_ERROR_INVALID_PARAMETER;
}

static BOOL is_bad_owner_err(DWORD gle) {
    return gle == G_ERROR_INVALID_WINDOW_HANDLE ||
           gle == G_ERROR_INVALID_HANDLE ||
           gle == G_ERROR_INVALID_PARAMETER;
}

static BOOL is_static_class(const WCHAR *cls) {
    static const char kWant[7] = "static";
    for (int i = 0; i < 6; ++i) {
        WCHAR ch = cls[i];
        if (ch >= L'A' && ch <= L'Z') {
            ch = (WCHAR)(ch - L'A' + L'a');
        }
        if (ch != (WCHAR)(unsigned char)kWant[i]) {
            return FALSE;
        }
    }
    return cls[6] == 0;
}

static void arm_idle(void) {
    g_mode                = MODE_IDLE;
    g_fired               = FALSE;
    g_fire_count          = 0;
    g_unexpected_dialogs  = 0;
    g_last_unexpected_dlg = NULL;
    g_owner_check         = NULL;
    g_cap_owner_disabled  = FALSE;
    g_cap_has_static      = FALSE;
    g_cap_ok_visible      = FALSE;
    g_cap_ok_enabled      = FALSE;
    g_cap_has_cancel      = FALSE;
    g_cap_title[0]        = 0;
    g_cap_static_cls[0]   = 0;
    g_cap_msg[0]          = 0;
}

static void arm_mode(int mode, HWND owner_check) {
    arm_idle();
    g_owner_check = owner_check;
    g_mode        = mode;
}

static LRESULT CALLBACK guest_profile_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0) {
        const G_CWPSTRUCT *cwp = (const G_CWPSTRUCT *)(uintptr_t)lParam;
        /* WM_SHOWWINDOW precedes the dialog's WS_VISIBLE transition. */
        if (cwp->message == G_WM_WINDOWPOSCHANGED && g_IsWindowVisible(cwp->hwnd)) {
            HWND hdlg = cwp->hwnd;
            HWND hok = (hdlg != g_owner_hwnd) ? g_GetDlgItem(hdlg, IDOK) : NULL;
            if (hok != NULL) {
                if (g_mode != MODE_IDLE && !g_fired) {
                    g_fired = TRUE;
                    g_fire_count++;
                    g_GetWindowTextW(hdlg, g_cap_title, 127);
                    HWND hstatic = g_GetDlgItem(hdlg, G_IDTEXT_STATIC);
                    g_cap_has_static = (hstatic != NULL);
                    if (hstatic != NULL) {
                        g_GetClassNameW(hstatic, g_cap_static_cls, 31);
                        g_GetWindowTextW(hstatic, g_cap_msg, 1023);
                    }
                    g_cap_ok_visible = g_IsWindowVisible(hok);
                    g_cap_ok_enabled = g_IsWindowEnabled(hok);
                    g_cap_has_cancel = (g_GetDlgItem(hdlg, IDCANCEL) != NULL);
                    if (g_owner_check != NULL) {
                        g_cap_owner_disabled = !g_IsWindowEnabled(g_owner_check);
                    }
                    if (g_mode == MODE_CLICK_OK) {
                        g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                    } else if (g_mode == MODE_COMMAND_OK) {
                        g_PostMessageW(hdlg, G_WM_COMMAND, (WPARAM)IDOK, (LPARAM)hok);
                    }
                } else if (g_mode == MODE_IDLE && hdlg != g_last_unexpected_dlg) {
                    /* Auto-dismiss any unexpected modal dialog so the test never hangs. */
                    g_last_unexpected_dlg = hdlg;
                    g_unexpected_dialogs++;
                    g_PostMessageW(hok, G_BM_CLICK, 0, 0);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(k32 != NULL && u32 != NULL && mpr != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(mpr));

    /* Resolve mpr.dll ordinal #4 only; verify no synthetic public name. */
    fn_mpr_ord4 p_ord4 = (fn_mpr_ord4)(void *)GetProcAddress(mpr, MAKEINTRESOURCEA(4));
    CHECK(p_ord4 != NULL);
    CHECK(GetProcAddress(mpr, "#4") == NULL);
    CHECK(GetProcAddress(mpr, "DoProfileErrorDialog") == NULL);

    GET(mpr, fn_WNetSetLastErrorW, WNetSetLastErrorW);

    GET(u32, fn_SetWindowsHookExW, SetWindowsHookExW);
    GET(u32, fn_UnhookWindowsHookEx, UnhookWindowsHookEx);
    GET(u32, fn_CallNextHookEx, CallNextHookEx);
    GET(u32, fn_GetDlgItem, GetDlgItem);
    GET(u32, fn_GetWindowTextW, GetWindowTextW);
    GET(u32, fn_GetClassNameW, GetClassNameW);
    GET(u32, fn_PostMessageW, PostMessageW);
    GET(u32, fn_IsWindowEnabled, IsWindowEnabled);
    GET(u32, fn_IsWindowVisible, IsWindowVisible);
    GET(u32, fn_CreateWindowExW, CreateWindowExW);
    GET(u32, fn_DestroyWindow, DestroyWindow);

    g_CallNextHookEx  = pCallNextHookEx;
    g_GetDlgItem      = pGetDlgItem;
    g_GetWindowTextW  = pGetWindowTextW;
    g_GetClassNameW   = pGetClassNameW;
    g_PostMessageW    = pPostMessageW;
    g_IsWindowEnabled = pIsWindowEnabled;
    g_IsWindowVisible = pIsWindowVisible;

    /* --------------------------------------------------------------------- */
    /* 1. Guard-page bad pointers and headless refusal (1459) without hook   */
    /* --------------------------------------------------------------------- */
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    /* Unterminated UTF-16 string straddling into PAGE_NOACCESS guard page. */
    WCHAR *straddle = (WCHAR *)(void *)(guard - 4);
    straddle[0] = L'A';
    straddle[1] = L'B';

    const LPCWSTR kDrive = L"Z:";
    const LPCWSTR kUnc   = L"\\\\filesrv\\share614";
    const LPCWSTR kProv  = L"Microsoft Windows Network";

    SetLastError(0u);
    p_ord4(NULL, (LPCWSTR)(const void *)guard, kUnc, kProv, G_ERROR_ACCESS_DENIED);
    CHECK(is_bad_ptr_err(GetLastError()));

    SetLastError(0u);
    p_ord4(NULL, kDrive, (LPCWSTR)(const void *)guard, kProv, G_ERROR_ACCESS_DENIED);
    CHECK(is_bad_ptr_err(GetLastError()));

    SetLastError(0u);
    p_ord4(NULL, kDrive, kUnc, (LPCWSTR)(const void *)guard, G_ERROR_ACCESS_DENIED);
    CHECK(is_bad_ptr_err(GetLastError()));

    SetLastError(0u);
    p_ord4(NULL, straddle, kUnc, kProv, G_ERROR_ACCESS_DENIED);
    CHECK(is_bad_ptr_err(GetLastError()));

    SetLastError(0u);
    p_ord4(NULL, kDrive, straddle, kProv, G_ERROR_ACCESS_DENIED);
    CHECK(is_bad_ptr_err(GetLastError()));

    SetLastError(0u);
    p_ord4(NULL, kDrive, kUnc, straddle, G_ERROR_ACCESS_DENIED);
    CHECK(is_bad_ptr_err(GetLastError()));

    SetLastError(0u);
    p_ord4(NULL, (LPCWSTR)(uintptr_t)0x1234, kUnc, kProv, G_ERROR_ACCESS_DENIED);
    CHECK(is_bad_ptr_err(GetLastError()));

    HWND owner = pCreateWindowExW(
        0, L"Static", L"Profile614Owner", WS_POPUP,
        0, 0, 120, 40, NULL, NULL, NULL, NULL
    );
    CHECK(owner != NULL);
    g_owner_hwnd = owner;

    /* Headless invocation without hook must reject with 1459. */
    SetLastError(0u);
    p_ord4(NULL, kDrive, kUnc, kProv, G_ERROR_ACCESS_DENIED);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);

    SetLastError(0u);
    p_ord4(owner, kDrive, kUnc, kProv, G_ERROR_ACCESS_DENIED);
    CHECK(GetLastError() == G_ERROR_REQUIRES_INTERACTIVE_WINSTATION);
    CHECK(pIsWindowEnabled(owner));

    /* --------------------------------------------------------------------- */
    /* 2. Real same-thread WH_CALLWNDPROC modal dialog observation & IDOK    */
    /* --------------------------------------------------------------------- */
    HHOOK hhk = pSetWindowsHookExW(G_WH_CALLWNDPROC, (void *)guest_profile_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    /* 2a. Bad pointers and bogus owner produce zero dialogs under active hook. */
    arm_idle();
    SetLastError(0u);
    p_ord4(owner, (LPCWSTR)(const void *)guard, kUnc, kProv, G_ERROR_ACCESS_DENIED);
    CHECK(is_bad_ptr_err(GetLastError()));

    SetLastError(0u);
    p_ord4(owner, kDrive, straddle, kProv, G_ERROR_ACCESS_DENIED);
    CHECK(is_bad_ptr_err(GetLastError()));

    SetLastError(0u);
    p_ord4(owner, kDrive, kUnc, (LPCWSTR)(const void *)guard, G_ERROR_ACCESS_DENIED);
    CHECK(is_bad_ptr_err(GetLastError()));

    SetLastError(0u);
    p_ord4((HWND)(uintptr_t)0xDEAD1234u, kDrive, kUnc, kProv, G_ERROR_ACCESS_DENIED);
    CHECK(is_bad_owner_err(GetLastError()));

    CHECK(g_unexpected_dialogs == 0);
    CHECK(pIsWindowEnabled(owner));

    /* 2b. Ownerless modal with ERROR_ACCESS_DENIED, dismissed via BM_CLICK on IDOK. */
    arm_mode(MODE_CLICK_OK, NULL);
    p_ord4(NULL, kDrive, kUnc, kProv, G_ERROR_ACCESS_DENIED);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_title[0] != 0);
    CHECK(g_cap_has_static && is_static_class(g_cap_static_cls));
    CHECK(wcsstr(g_cap_msg, L"Z:") != NULL);
    CHECK(wcsstr(g_cap_msg, L"\\\\filesrv\\share614") != NULL);
    CHECK(wcsstr(g_cap_msg, L"Microsoft Windows Network") != NULL);
    CHECK(wcsstr(g_cap_msg, L"Access is denied") != NULL);
    CHECK(g_cap_ok_visible && g_cap_ok_enabled && !g_cap_has_cancel);

    /* 2c. Owned modal with ERROR_ACCESS_DENIED, dismissed via WM_COMMAND(IDOK). */
    arm_mode(MODE_COMMAND_OK, owner);
    p_ord4(owner, L"X:", L"\\\\corpsrv\\docs614", L"GuestNetProvider", G_ERROR_ACCESS_DENIED);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_owner_disabled && pIsWindowEnabled(owner));
    CHECK(g_cap_title[0] != 0);
    CHECK(g_cap_has_static && is_static_class(g_cap_static_cls));
    CHECK(wcsstr(g_cap_msg, L"X:") != NULL);
    CHECK(wcsstr(g_cap_msg, L"\\\\corpsrv\\docs614") != NULL);
    CHECK(wcsstr(g_cap_msg, L"GuestNetProvider") != NULL);
    CHECK(wcsstr(g_cap_msg, L"Access is denied") != NULL);
    CHECK(g_cap_ok_visible && g_cap_ok_enabled && !g_cap_has_cancel);

    /* 2d. Odd (+1) unaligned UTF-16 strings with 0xCC sentinels untouched. */
    static const WCHAR kOddLocal[]  = L"Y:";
    static const WCHAR kOddRemote[] = L"\\\\unalignedsrv\\share614";
    static const WCHAR kOddProv[]   = L"OddAlignProvider";
    BYTE raw_local[sizeof(kOddLocal) + 4];
    BYTE raw_remote[sizeof(kOddRemote) + 4];
    BYTE raw_prov[sizeof(kOddProv) + 4];
    memset(raw_local, 0xCC, sizeof(raw_local));
    memset(raw_remote, 0xCC, sizeof(raw_remote));
    memset(raw_prov, 0xCC, sizeof(raw_prov));
    memcpy(raw_local + 1, kOddLocal, sizeof(kOddLocal));
    memcpy(raw_remote + 1, kOddRemote, sizeof(kOddRemote));
    memcpy(raw_prov + 1, kOddProv, sizeof(kOddProv));

    arm_mode(MODE_CLICK_OK, NULL);
    p_ord4(
        NULL,
        (LPCWSTR)(const void *)(raw_local + 1),
        (LPCWSTR)(const void *)(raw_remote + 1),
        (LPCWSTR)(const void *)(raw_prov + 1),
        G_ERROR_ACCESS_DENIED
    );
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(raw_local[0] == 0xCC && raw_local[1 + sizeof(kOddLocal)] == 0xCC);
    CHECK(raw_remote[0] == 0xCC && raw_remote[1 + sizeof(kOddRemote)] == 0xCC);
    CHECK(raw_prov[0] == 0xCC && raw_prov[1 + sizeof(kOddProv)] == 0xCC);
    CHECK(g_cap_has_static && is_static_class(g_cap_static_cls));
    CHECK(wcsstr(g_cap_msg, L"Y:") != NULL);
    CHECK(wcsstr(g_cap_msg, L"\\\\unalignedsrv\\share614") != NULL);
    CHECK(wcsstr(g_cap_msg, L"OddAlignProvider") != NULL);
    CHECK(wcsstr(g_cap_msg, L"Access is denied") != NULL);

    /* 2e. Exact-fit UTF-16 strings ending directly at PAGE_NOACCESS guard page. */
    static const WCHAR kEdgeLocal[]  = L"V:";
    static const WCHAR kEdgeRemote[] = L"\\\\edgesrv\\guard614";
    static const WCHAR kEdgeProv[]   = L"EdgeProv614";

    BYTE *edge_remote = guard - sizeof(kEdgeRemote);
    memcpy(edge_remote, kEdgeRemote, sizeof(kEdgeRemote));
    arm_mode(MODE_CLICK_OK, NULL);
    p_ord4(NULL, kEdgeLocal, (LPCWSTR)(const void *)edge_remote, kEdgeProv, G_ERROR_ACCESS_DENIED);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_has_static && is_static_class(g_cap_static_cls));
    CHECK(wcsstr(g_cap_msg, L"V:") != NULL);
    CHECK(wcsstr(g_cap_msg, L"\\\\edgesrv\\guard614") != NULL);
    CHECK(wcsstr(g_cap_msg, L"EdgeProv614") != NULL);
    CHECK(wcsstr(g_cap_msg, L"Access is denied") != NULL);

    BYTE *edge_local = guard - sizeof(kEdgeLocal);
    memcpy(edge_local, kEdgeLocal, sizeof(kEdgeLocal));
    arm_mode(MODE_COMMAND_OK, NULL);
    p_ord4(NULL, (LPCWSTR)(const void *)edge_local, kEdgeRemote, kEdgeProv, G_ERROR_ACCESS_DENIED);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_has_static && is_static_class(g_cap_static_cls));
    CHECK(wcsstr(g_cap_msg, L"V:") != NULL);
    CHECK(wcsstr(g_cap_msg, L"\\\\edgesrv\\guard614") != NULL);
    CHECK(wcsstr(g_cap_msg, L"Access is denied") != NULL);

    BYTE *edge_prov = guard - sizeof(kEdgeProv);
    memcpy(edge_prov, kEdgeProv, sizeof(kEdgeProv));
    arm_mode(MODE_CLICK_OK, NULL);
    p_ord4(NULL, kEdgeLocal, kEdgeRemote, (LPCWSTR)(const void *)edge_prov, G_ERROR_ACCESS_DENIED);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_has_static && is_static_class(g_cap_static_cls));
    CHECK(wcsstr(g_cap_msg, L"EdgeProv614") != NULL);
    CHECK(wcsstr(g_cap_msg, L"Access is denied") != NULL);

    /* 2f. Optional NULL / empty local, remote, and provider strings. */
    arm_mode(MODE_CLICK_OK, NULL);
    p_ord4(NULL, NULL, L"\\\\nullsrv\\deviceless", kProv, G_ERROR_ACCESS_DENIED);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_has_static && is_static_class(g_cap_static_cls));
    CHECK(wcsstr(g_cap_msg, L"\\\\nullsrv\\deviceless") != NULL);
    CHECK(wcsstr(g_cap_msg, L"Microsoft Windows Network") != NULL);
    CHECK(wcsstr(g_cap_msg, L"Access is denied") != NULL);

    arm_mode(MODE_CLICK_OK, NULL);
    p_ord4(NULL, L"", NULL, NULL, G_ERROR_ACCESS_DENIED);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_has_static && is_static_class(g_cap_static_cls));
    CHECK(wcsstr(g_cap_msg, L"Access is denied") != NULL);

    /* 2g. ERROR_EXTENDED_ERROR (1208) uses WNetGetLastErrorW text & provider. */
    pWNetSetLastErrorW(0x4321u, L"Extended profile failure", L"ExtProvider614");
    arm_mode(MODE_CLICK_OK, NULL);
    p_ord4(NULL, L"W:", L"\\\\extsrv\\profile", L"IgnoredProvider", G_ERROR_EXTENDED_ERROR);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_has_static && is_static_class(g_cap_static_cls));
    CHECK(wcsstr(g_cap_msg, L"W:") != NULL);
    CHECK(wcsstr(g_cap_msg, L"\\\\extsrv\\profile") != NULL);
    CHECK(wcsstr(g_cap_msg, L"ExtProvider614") != NULL);
    CHECK(wcsstr(g_cap_msg, L"Extended profile failure") != NULL);
    pWNetSetLastErrorW(0u, L"", L"");

    /* 2h. ERROR_CANCELLED (1223) formats cancelled error message. */
    arm_mode(MODE_CLICK_OK, NULL);
    p_ord4(NULL, L"U:", L"\\\\cancelsrv\\profile", L"CancelProvider614", G_ERROR_CANCELLED);
    g_mode = MODE_IDLE;
    CHECK(g_fired && g_fire_count == 1 && g_unexpected_dialogs == 0);
    CHECK(g_cap_has_static && is_static_class(g_cap_static_cls));
    CHECK(wcsstr(g_cap_msg, L"U:") != NULL);
    CHECK(wcsstr(g_cap_msg, L"\\\\cancelsrv\\profile") != NULL);
    CHECK(wcsstr(g_cap_msg, L"CancelProvider614") != NULL);

    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(FreeLibrary(mpr));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_profile614");
    return 0;
}
