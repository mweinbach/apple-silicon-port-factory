// Dynamic Win64 guest test for shdocvw.dll #119 and #120
// (historical SHCreateDesktop and SHDesktopMessageLoop, matching retail
//  shell32.dll #200 RVA 0x106330/0x14e2e0 and #201 RVA 0x0cf3f0/0x139450).
//
// Exercises:
//   - Ordinal-only (-noname) resolution in Wine 12 shdocvw.spec (#119, #120
//     present; named exports and "#119"/"#120" strings absent)
//   - Real Progman / "Program Manager" window creation, virtual-screen sizing,
//     retail desktop properties, and guest-local SetShellWindowEx / SetProgmanWindow
//     ownership
//   - Real checked Win64 IDeskTray COM callouts (AddRef, GetTrayWindow,
//     SetDesktopWindow, AppBarGetState, SetVar, Release)
//   - Real guest Win32 message loop pumping messages to both Progman and tray
//     windows, WM_ERASEBKGND, WM_CLOSE -> TM_SHUTDOWN, WM_ENDSESSION -> SetVar(0,0),
//     cross-thread wakeup, and full teardown/rollback
//   - Stale handle, wrong-thread, re-entrant loop, synthetic WM_CREATE/WM_NCCREATE,
//     forged Progman creation, tampered window slot 0, foreign Progman class,
//     no-dummy-tray/no-autoaccept checks, and 16 KiB PAGE_NOACCESS guard boundaries.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE                 0x4000u
#define GET(lib, type, name)        type p_##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p_##name)

#define G_S_OK                      ((HRESULT)0x00000000L)
#define G_E_NOINTERFACE             ((HRESULT)0x80004002L)
#define G_E_FAIL                    ((HRESULT)0x80004005L)

#define G_WS_POPUP                  0x80000000u
#define G_WS_CLIPCHILDREN           0x02000000u
#define G_WS_EX_TOOLWINDOW          0x00000080u

#define G_GWL_STYLE                 (-16)
#define G_GWL_EXSTYLE               (-20)
#define G_PM_REMOVE                 0x0001u

#define G_SM_XVIRTUALSCREEN         76
#define G_SM_YVIRTUALSCREEN         77

#define G_WM_CREATE                 0x0001u
#define G_WM_CLOSE                  0x0010u
#define G_WM_QUIT                   0x0012u
#define G_WM_ERASEBKGND             0x0014u
#define G_WM_ENDSESSION             0x0016u
#define G_WM_NCCREATE               0x0081u
#define G_TM_SHUTDOWN               0x0556u
#define G_TM_DESKTOPSTATE           0x0559u
#define G_WM_APP_REENTRANT          0x8001u
#define G_WM_APP_PING               0x8002u

#define G_ERROR_ACCESS_DENIED       5u
#define G_ERROR_INVALID_HANDLE      6u
#define G_ERROR_CLASS_ALREADY_EXISTS 1410u

/* Export typedefs for shdocvw.dll #119, #120 */
typedef HANDLE  (WINAPI *fn_SHCreateDesktop)(void *pdt);
typedef BOOL    (WINAPI *fn_SHDesktopMessageLoop)(HANDLE hDesktop);

/* user32 typedefs loaded dynamically so the guest needs no extra import libs */
typedef ATOM    (WINAPI *fn_RegisterClassW)(const WNDCLASSW *lpWndClass);
typedef BOOL    (WINAPI *fn_UnregisterClassW)(LPCWSTR lpClassName, HINSTANCE hInstance);
typedef HWND    (WINAPI *fn_CreateWindowExW)(
    DWORD ex, LPCWSTR cls, LPCWSTR title, DWORD style,
    int x, int y, int w, int h, HWND parent, HMENU menu, HINSTANCE inst, LPVOID param
);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND hwnd);
typedef BOOL    (WINAPI *fn_IsWindow)(HWND hwnd);
typedef HWND    (WINAPI *fn_FindWindowW)(LPCWSTR cls, LPCWSTR title);
typedef int     (WINAPI *fn_GetClassNameW)(HWND hwnd, LPWSTR buf, int maxCount);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND hwnd, LPWSTR buf, int maxCount);
typedef LONG    (WINAPI *fn_GetWindowLongW)(HWND hwnd, int idx);
typedef LONG_PTR (WINAPI *fn_GetWindowLongPtrW)(HWND hwnd, int idx);
typedef LONG_PTR (WINAPI *fn_SetWindowLongPtrW)(HWND hwnd, int idx, LONG_PTR val);
typedef HANDLE  (WINAPI *fn_GetPropW)(HWND hwnd, LPCWSTR str);
typedef HWND    (WINAPI *fn_GetShellWindow)(void);
typedef BOOL    (WINAPI *fn_SetShellWindow)(HWND hwnd);
typedef HWND    (WINAPI *fn_GetProgmanWindow)(void);
typedef BOOL    (WINAPI *fn_PeekMessageW)(LPMSG msg, HWND hwnd, UINT min, UINT max, UINT remove);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND hwnd, UINT msg, WPARAM w, LPARAM l);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND hwnd, UINT msg, WPARAM w, LPARAM l);
typedef void    (WINAPI *fn_PostQuitMessage)(int exitCode);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND hwnd, UINT msg, WPARAM w, LPARAM l);
typedef int     (WINAPI *fn_GetSystemMetrics)(int idx);
typedef BOOL    (WINAPI *fn_GetWindowRect)(HWND hwnd, LPRECT rc);

static fn_SHCreateDesktop       g_SHCreateDesktop = NULL;
static fn_SHDesktopMessageLoop  g_SHDesktopMessageLoop = NULL;
static fn_DefWindowProcW        g_DefWindowProcW = NULL;
static fn_DestroyWindow         g_DestroyWindow = NULL;
static fn_FindWindowW           g_FindWindowW = NULL;
static fn_PostMessageW          g_PostMessageW = NULL;
static fn_PostQuitMessage       g_PostQuitMessage = NULL;
static fn_SetWindowLongPtrW     g_SetWindowLongPtrW = NULL;
static fn_PeekMessageW          g_PeekMessageW = NULL;

/* Live guest IDeskTray state */
typedef struct {
    volatile LONG refs;
    volatile LONG addref_calls;
    volatile LONG release_calls;
    volatile LONG appbar_calls;
    volatile LONG get_tray_calls;
    volatile LONG set_desktop_calls;
    volatile LONG set_desktop_null_calls;
    volatile LONG set_var_calls;
    int32_t       last_var;
    uint32_t      last_val;
    HWND          tray_hwnd;
    HWND          desktop_hwnd;
    HRESULT       get_tray_hr;
    HRESULT       set_desktop_hr;
    int           destroy_progman_in_get_tray;
    void         *corrupt_vtbl_page_in_get_tray;
} GuestTrayState;

typedef struct {
    const void *const *vtbl;
    GuestTrayState    *state;
} GuestDeskTray;

static GuestTrayState *read_tray_state(void *this_ptr) {
    GuestTrayState *st = NULL;
    memcpy(&st, (const uint8_t *)this_ptr + offsetof(GuestDeskTray, state), sizeof(st));
    return st;
}

static HRESULT WINAPI guest_tray_qi(void *this_ptr, const GUID *riid, void **ppv) {
    (void)this_ptr;
    (void)riid;
    if (ppv) {
        *ppv = NULL;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI guest_tray_addref(void *this_ptr) {
    GuestTrayState *st = read_tray_state(this_ptr);
    InterlockedIncrement(&st->addref_calls);
    return (ULONG)InterlockedIncrement(&st->refs);
}

static ULONG WINAPI guest_tray_release(void *this_ptr) {
    GuestTrayState *st = read_tray_state(this_ptr);
    InterlockedIncrement(&st->release_calls);
    return (ULONG)InterlockedDecrement(&st->refs);
}

static UINT WINAPI guest_tray_appbar_get_state(void *this_ptr) {
    GuestTrayState *st = read_tray_state(this_ptr);
    InterlockedIncrement(&st->appbar_calls);
    return 2u; /* ABS_ALWAYSONTOP */
}

static HRESULT WINAPI guest_tray_get_tray_window(void *this_ptr, HWND *phwnd) {
    GuestTrayState *st = read_tray_state(this_ptr);
    InterlockedIncrement(&st->get_tray_calls);
    if (st->destroy_progman_in_get_tray) {
        st->destroy_progman_in_get_tray = 0;
        HWND prog = g_FindWindowW(L"Progman", NULL);
        if (prog) {
            g_DestroyWindow(prog);
        }
    }
    if (st->corrupt_vtbl_page_in_get_tray) {
        void *pg = st->corrupt_vtbl_page_in_get_tray;
        st->corrupt_vtbl_page_in_get_tray = NULL;
        DWORD old_prot = 0;
        VirtualProtect(pg, PAGE_STRIDE, PAGE_NOACCESS, &old_prot);
    }
    if (phwnd) {
        *phwnd = st->tray_hwnd;
    }
    return st->get_tray_hr;
}

static HRESULT WINAPI guest_tray_set_desktop_window(void *this_ptr, HWND hwnd) {
    GuestTrayState *st = read_tray_state(this_ptr);
    if (!hwnd) {
        InterlockedIncrement(&st->set_desktop_null_calls);
    } else {
        InterlockedIncrement(&st->set_desktop_calls);
    }
    st->desktop_hwnd = hwnd;
    return st->set_desktop_hr;
}

static HRESULT WINAPI guest_tray_set_var(void *this_ptr, int var, ULONG val) {
    GuestTrayState *st = read_tray_state(this_ptr);
    InterlockedIncrement(&st->set_var_calls);
    st->last_var = (int32_t)var;
    st->last_val = (uint32_t)val;
    return G_S_OK;
}

static const void *const g_guest_tray_vtbl[7] = {
    (const void *)guest_tray_qi,
    (const void *)guest_tray_addref,
    (const void *)guest_tray_release,
    (const void *)guest_tray_appbar_get_state,
    (const void *)guest_tray_get_tray_window,
    (const void *)guest_tray_set_desktop_window,
    (const void *)guest_tray_set_var,
};

static void init_tray_state(GuestTrayState *st, HWND tray_hwnd) {
    memset(st, 0, sizeof(*st));
    st->refs = 1;
    st->last_var = -1;
    st->last_val = 0xFFFFFFFFu;
    st->tray_hwnd = tray_hwnd;
    st->get_tray_hr = G_S_OK;
    st->set_desktop_hr = G_S_OK;
}

/* Guest tray window procedure */
static volatile LONG g_desktop_state_msgs = 0;
static volatile LONG g_shutdown_msgs = 0;
static volatile LONG_PTR g_last_shutdown_lparam = 0;
static volatile LONG g_ping_msgs = 0;
static volatile LONG g_reentrant_result = -1;
static HANDLE g_active_desktop_handle = NULL;
static HWND g_active_progman_hwnd = NULL;

static LRESULT CALLBACK guest_tray_wnd_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == G_TM_DESKTOPSTATE) {
        InterlockedIncrement(&g_desktop_state_msgs);
        return 0;
    }
    if (msg == G_TM_SHUTDOWN) {
        InterlockedIncrement(&g_shutdown_msgs);
        g_last_shutdown_lparam = (LONG_PTR)lp;
        return 0;
    }
    if (msg == G_WM_APP_PING) {
        InterlockedIncrement(&g_ping_msgs);
        return 0;
    }
    if (msg == G_WM_APP_REENTRANT) {
        BOOL r = g_SHDesktopMessageLoop(g_active_desktop_handle);
        g_reentrant_result = (LONG)r;
        if (g_active_progman_hwnd) {
            g_SetWindowLongPtrW(g_active_progman_hwnd, 0, (LONG_PTR)0xDEADu);
        }
        g_PostQuitMessage(0);
        return 0;
    }
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

typedef struct {
    HANDLE desktop_handle;
    HWND   progman_hwnd;
    BOOL   wrong_thread_ret;
    DWORD  wrong_thread_err;
} WorkerArgs;

static DWORD WINAPI endsession_worker(LPVOID arg) {
    WorkerArgs *w = (WorkerArgs *)arg;
    SetLastError(0);
    w->wrong_thread_ret = g_SHDesktopMessageLoop(w->desktop_handle);
    w->wrong_thread_err = GetLastError();
    /* WM_ENDSESSION(FALSE) is a no-op; repeated WM_ENDSESSION(TRUE) invokes SetVar once. */
    g_PostMessageW(w->progman_hwnd, G_WM_ENDSESSION, 0, 0);
    g_PostMessageW(w->progman_hwnd, G_WM_ENDSESSION, 1, 0);
    g_PostMessageW(w->progman_hwnd, G_WM_ENDSESSION, 1, 0);
    return 0;
}

static DWORD WINAPI abandon_desktop(LPVOID arg) {
    return g_SHCreateDesktop(arg) ? 0 : 1;
}

static void drain_messages(void) {
    MSG m;
    while (g_PeekMessageW(&m, NULL, G_WM_QUIT, G_WM_QUIT, G_PM_REMOVE)) {}
}

int main(void) {
    HMODULE shdocvw = LoadLibraryW(L"shdocvw.dll");
    CHECK(shdocvw != NULL);
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(user32 != NULL);

    /* Ordinal-only (-noname) visibility in Wine 12 shdocvw.spec */
    g_SHCreateDesktop = (fn_SHCreateDesktop)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(119));
    g_SHDesktopMessageLoop = (fn_SHDesktopMessageLoop)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(120));
    CHECK(g_SHCreateDesktop != NULL);
    CHECK(g_SHDesktopMessageLoop != NULL);
    CHECK(GetProcAddress(shdocvw, "SHCreateDesktop") == NULL);
    CHECK(GetProcAddress(shdocvw, "SHDesktopMessageLoop") == NULL);
    CHECK(GetProcAddress(shdocvw, "#119") == NULL);
    CHECK(GetProcAddress(shdocvw, "#120") == NULL);

    GET(user32, fn_RegisterClassW, RegisterClassW);
    GET(user32, fn_UnregisterClassW, UnregisterClassW);
    GET(user32, fn_CreateWindowExW, CreateWindowExW);
    GET(user32, fn_DestroyWindow, DestroyWindow);
    GET(user32, fn_IsWindow, IsWindow);
    GET(user32, fn_FindWindowW, FindWindowW);
    GET(user32, fn_GetClassNameW, GetClassNameW);
    GET(user32, fn_GetWindowTextW, GetWindowTextW);
    GET(user32, fn_GetWindowLongW, GetWindowLongW);
    GET(user32, fn_GetWindowLongPtrW, GetWindowLongPtrW);
    GET(user32, fn_SetWindowLongPtrW, SetWindowLongPtrW);
    GET(user32, fn_GetPropW, GetPropW);
    GET(user32, fn_GetShellWindow, GetShellWindow);
    GET(user32, fn_SetShellWindow, SetShellWindow);
    GET(user32, fn_GetProgmanWindow, GetProgmanWindow);
    GET(user32, fn_PeekMessageW, PeekMessageW);
    GET(user32, fn_PostMessageW, PostMessageW);
    GET(user32, fn_SendMessageW, SendMessageW);
    GET(user32, fn_PostQuitMessage, PostQuitMessage);
    GET(user32, fn_DefWindowProcW, DefWindowProcW);
    GET(user32, fn_GetSystemMetrics, GetSystemMetrics);
    GET(user32, fn_GetWindowRect, GetWindowRect);

    g_DefWindowProcW = p_DefWindowProcW;
    g_DestroyWindow = p_DestroyWindow;
    g_FindWindowW = p_FindWindowW;
    g_PostMessageW = p_PostMessageW;
    g_PostQuitMessage = p_PostQuitMessage;
    g_SetWindowLongPtrW = p_SetWindowLongPtrW;
    g_PeekMessageW = p_PeekMessageW;

    /* Register guest tray window class and create a live guest tray window */
    WNDCLASSW twc;
    memset(&twc, 0, sizeof(twc));
    twc.lpfnWndProc = guest_tray_wnd_proc;
    twc.lpszClassName = L"ZeroDesktop325GuestTray";
    CHECK(p_RegisterClassW(&twc) != 0);

    HWND tray_hwnd = p_CreateWindowExW(
        0, L"ZeroDesktop325GuestTray", L"GuestTray",
        G_WS_POPUP, 0, 0, 120, 32, NULL, NULL, NULL, NULL
    );
    CHECK(tray_hwnd != NULL && p_IsWindow(tray_hwnd));
    CHECK(p_GetShellWindow() == NULL);
    CHECK(p_GetProgmanWindow() == NULL);

    /* ---------------------------------------------------------------------
     * 1. Positive full lifecycle: Progman creation, shell ownership, COM
     *    callouts, real guest message loop, re-entrancy & stale guards,
     *    and complete teardown.
     * --------------------------------------------------------------------- */
    GuestTrayState st1;
    init_tray_state(&st1, tray_hwnd);
    GuestDeskTray tray1 = { g_guest_tray_vtbl, &st1 };

    HANDLE h1 = g_SHCreateDesktop(&tray1);
    CHECK(h1 != NULL);
    CHECK(st1.addref_calls == 1 && st1.refs == 2);
    CHECK(st1.get_tray_calls == 1 && st1.set_desktop_calls == 1);

    HWND prog1 = st1.desktop_hwnd;
    CHECK(prog1 != NULL && prog1 != tray_hwnd && (uintptr_t)prog1 != (uintptr_t)h1);
    CHECK(p_IsWindow(prog1));
    CHECK(p_GetShellWindow() == prog1);
    CHECK(p_GetProgmanWindow() == prog1);
    CHECK(p_FindWindowW(L"Progman", L"Program Manager") == prog1);

    wchar_t cls_buf[32], title_buf[64];
    memset(cls_buf, 0, sizeof(cls_buf));
    memset(title_buf, 0, sizeof(title_buf));
    CHECK(p_GetClassNameW(prog1, cls_buf, 32) > 0 && wcscmp(cls_buf, L"Progman") == 0);
    CHECK(p_GetWindowTextW(prog1, title_buf, 64) > 0 && wcscmp(title_buf, L"Program Manager") == 0);

    DWORD style1 = (DWORD)p_GetWindowLongW(prog1, G_GWL_STYLE);
    DWORD exstyle1 = (DWORD)p_GetWindowLongW(prog1, G_GWL_EXSTYLE);
    CHECK((style1 & (G_WS_POPUP | G_WS_CLIPCHILDREN)) == (G_WS_POPUP | G_WS_CLIPCHILDREN));
    CHECK((exstyle1 & G_WS_EX_TOOLWINDOW) == G_WS_EX_TOOLWINDOW);
    CHECK((uintptr_t)p_GetWindowLongPtrW(prog1, 0) == (uintptr_t)h1);

    RECT rc1;
    memset(&rc1, 0, sizeof(rc1));
    CHECK(p_GetWindowRect(prog1, &rc1));
    CHECK(rc1.left == p_GetSystemMetrics(G_SM_XVIRTUALSCREEN));
    CHECK(rc1.top == p_GetSystemMetrics(G_SM_YVIRTUALSCREEN));

    CHECK(p_GetPropW(prog1, L"AllowConsentToStealFocus") != NULL);
    CHECK(p_GetPropW(prog1, L"NonRudeHWND") != NULL);
    CHECK(p_GetPropW(prog1, L"DesktopWindow") != NULL);
    CHECK(p_GetPropW(prog1, L"MultimonitorActivationException") != NULL);
    CHECK(p_GetPropW(prog1, L"pszDesktopTitleW") != NULL);

    /* Repeated synthetic WM_CREATE / WM_NCCREATE must not re-invoke tray callbacks */
    CHECK(p_SendMessageW(prog1, G_WM_CREATE, 0, 0) == 0);
    CHECK(p_SendMessageW(prog1, G_WM_NCCREATE, 0, 0) == 0);
    CHECK(st1.get_tray_calls == 1 && st1.set_desktop_calls == 1);

    /* Forged CreateWindowExW("Progman", ...) with active handle fails WM_NCCREATE */
    CHECK(p_CreateWindowExW(
        0, L"Progman", L"Forged", G_WS_POPUP, 0, 0, 16, 16, NULL, NULL, NULL, h1
    ) == NULL);

    /* Second SHCreateDesktop while shell is already owned fails and rolls back */
    GuestTrayState st_dup;
    init_tray_state(&st_dup, tray_hwnd);
    GuestDeskTray tray_dup = { g_guest_tray_vtbl, &st_dup };
    CHECK(g_SHCreateDesktop(&tray_dup) == NULL);
    CHECK(st_dup.set_desktop_calls == 1 && st_dup.set_desktop_null_calls == 1);
    CHECK(st_dup.refs == 1 && st_dup.release_calls == 1);
    CHECK(p_GetShellWindow() == prog1 && p_GetProgmanWindow() == prog1);

    /* Queue real messages through the guest message loop */
    g_active_desktop_handle = h1;
    g_active_progman_hwnd = prog1;
    CHECK(p_PostMessageW(prog1, G_WM_ERASEBKGND, 0, 0));
    CHECK(p_PostMessageW(prog1, G_WM_CLOSE, 0, (LPARAM)0x4321));
    CHECK(p_PostMessageW(tray_hwnd, G_WM_APP_PING, 0, 0));
    CHECK(p_PostMessageW(tray_hwnd, G_WM_APP_REENTRANT, 0, 0));

    CHECK(g_SHDesktopMessageLoop(h1) == TRUE);

    CHECK(g_desktop_state_msgs == 1);
    CHECK(st1.appbar_calls == 1);
    CHECK(g_shutdown_msgs == 1 && g_last_shutdown_lparam == 0x4321);
    CHECK(g_ping_msgs == 1);
    CHECK(g_reentrant_result == FALSE);

    CHECK(!p_IsWindow(prog1));
    CHECK(p_GetShellWindow() == NULL);
    CHECK(p_GetProgmanWindow() == NULL);
    CHECK(st1.release_calls == 1 && st1.refs == 1);

    /* WM_NCDESTROY posted WM_QUIT to tray_hwnd */
    MSG qmsg;
    memset(&qmsg, 0, sizeof(qmsg));
    CHECK(p_PeekMessageW(&qmsg, tray_hwnd, G_WM_QUIT, G_WM_QUIT, G_PM_REMOVE));
    CHECK(qmsg.message == G_WM_QUIT && qmsg.hwnd == tray_hwnd);

    /* Stale handle rejected without double-releasing tray */
    SetLastError(0);
    CHECK(g_SHDesktopMessageLoop(h1) == FALSE);
    CHECK(GetLastError() == G_ERROR_INVALID_HANDLE);
    CHECK(st1.release_calls == 1 && st1.refs == 1);
    drain_messages();

    /* ---------------------------------------------------------------------
     * 2. Positive WM_ENDSESSION + cross-thread rejection & WaitMessage wakeup
     * --------------------------------------------------------------------- */
    GuestTrayState st2;
    init_tray_state(&st2, tray_hwnd);
    GuestDeskTray tray2 = { g_guest_tray_vtbl, &st2 };

    HANDLE h2 = g_SHCreateDesktop(&tray2);
    CHECK(h2 != NULL && st2.desktop_hwnd != NULL);
    HWND prog2 = st2.desktop_hwnd;

    WorkerArgs wa;
    memset(&wa, 0, sizeof(wa));
    wa.desktop_handle = h2;
    wa.progman_hwnd = prog2;
    wa.wrong_thread_ret = TRUE;
    HANDLE th = CreateThread(NULL, 0, endsession_worker, &wa, 0, NULL);
    CHECK(th != NULL);

    CHECK(g_SHDesktopMessageLoop(h2) == TRUE);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(th));

    CHECK(wa.wrong_thread_ret == FALSE && wa.wrong_thread_err == G_ERROR_ACCESS_DENIED);
    CHECK(st2.set_var_calls == 1 && st2.last_var == 0 && st2.last_val == 0u);
    CHECK(!p_IsWindow(prog2));
    CHECK(p_GetShellWindow() == NULL && p_GetProgmanWindow() == NULL);
    CHECK(st2.release_calls == 1 && st2.refs == 1);
    drain_messages();

    /* ---------------------------------------------------------------------
     * 3. Negative & rollback checks (no dummy tray, no autoaccept)
     * --------------------------------------------------------------------- */
    CHECK(g_SHCreateDesktop(NULL) == NULL);
    CHECK(g_SHDesktopMessageLoop(NULL) == FALSE);
    CHECK(g_SHDesktopMessageLoop(INVALID_HANDLE_VALUE) == FALSE);
    CHECK(g_SHDesktopMessageLoop((HANDLE)tray_hwnd) == FALSE);
    CHECK(g_SHDesktopMessageLoop((HANDLE)(uintptr_t)0x12345678u) == FALSE);

    /* GetTrayWindow -> E_FAIL */
    GuestTrayState st_neg;
    init_tray_state(&st_neg, tray_hwnd);
    st_neg.get_tray_hr = G_E_FAIL;
    GuestDeskTray tray_neg = { g_guest_tray_vtbl, &st_neg };
    CHECK(g_SHCreateDesktop(&tray_neg) == NULL);
    CHECK(st_neg.refs == 1 && st_neg.set_desktop_calls == 0);
    CHECK(p_GetShellWindow() == NULL && p_GetProgmanWindow() == NULL);
    CHECK(!p_PeekMessageW(&qmsg, NULL, G_WM_QUIT, G_WM_QUIT, G_PM_REMOVE));

    /* GetTrayWindow -> S_OK with NULL HWND (no dummy tray) */
    init_tray_state(&st_neg, NULL);
    CHECK(g_SHCreateDesktop(&tray_neg) == NULL);
    CHECK(st_neg.refs == 1 && st_neg.set_desktop_calls == 0);

    /* GetTrayWindow -> S_OK with bogus non-window HWND (no autoaccept) */
    init_tray_state(&st_neg, (HWND)(uintptr_t)0x000BAD00u);
    CHECK(g_SHCreateDesktop(&tray_neg) == NULL);
    CHECK(st_neg.refs == 1 && st_neg.set_desktop_calls == 0);

    /* SetDesktopWindow -> E_FAIL */
    init_tray_state(&st_neg, tray_hwnd);
    st_neg.set_desktop_hr = G_E_FAIL;
    CHECK(g_SHCreateDesktop(&tray_neg) == NULL);
    CHECK(st_neg.refs == 1 && st_neg.set_desktop_calls == 1);
    CHECK(p_GetShellWindow() == NULL && p_GetProgmanWindow() == NULL);

    /* GetTrayWindow synchronously destroys Progman */
    init_tray_state(&st_neg, tray_hwnd);
    st_neg.destroy_progman_in_get_tray = 1;
    CHECK(g_SHCreateDesktop(&tray_neg) == NULL);
    CHECK(st_neg.refs == 1);
    CHECK(p_GetShellWindow() == NULL && p_GetProgmanWindow() == NULL);

    /* Pre-existing shell window ownership blocks creation and rolls back */
    CHECK(p_SetShellWindow(tray_hwnd));
    init_tray_state(&st_neg, tray_hwnd);
    CHECK(g_SHCreateDesktop(&tray_neg) == NULL);
    CHECK(st_neg.set_desktop_calls == 1 && st_neg.set_desktop_null_calls == 1);
    CHECK(st_neg.refs == 1);
    CHECK(p_DestroyWindow(tray_hwnd));
    CHECK(p_GetShellWindow() == NULL);

    /* Recreate tray_hwnd for guard boundary tests */
    tray_hwnd = p_CreateWindowExW(
        0, L"ZeroDesktop325GuestTray", L"GuestTray2",
        G_WS_POPUP, 0, 0, 120, 32, NULL, NULL, NULL, NULL
    );
    CHECK(tray_hwnd != NULL);

    /* ---------------------------------------------------------------------
     * 4. 16 KiB (0x4000) PAGE_NOACCESS guard boundaries, mid-flight vtable
     *    corruption, and unaligned (+1) valid IDeskTray / vtable.
     * --------------------------------------------------------------------- */
    uint8_t *pages = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE
    );
    CHECK(pages != NULL);
    uint8_t *guard = pages + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    /* Direct PAGE_NOACCESS and guard-straddling IDeskTray pointer */
    CHECK(g_SHCreateDesktop(guard) == NULL);
    CHECK(g_SHCreateDesktop(guard - 4) == NULL);

    /* Valid object with PAGE_NOACCESS vtable */
    init_tray_state(&st_neg, tray_hwnd);
    GuestDeskTray bad_tray = { (const void *const *)guard, &st_neg };
    CHECK(g_SHCreateDesktop(&bad_tray) == NULL);
    CHECK(st_neg.addref_calls == 0);

    /* Truncated 7-slot vtable straddling 16 KiB guard at slot 6 */
    uint8_t *trunc_vtbl = guard - (7u * sizeof(void *) - 4u);
    memcpy(trunc_vtbl, g_guest_tray_vtbl, 6u * sizeof(void *));
    bad_tray.vtbl = (const void *const *)trunc_vtbl;
    CHECK(g_SHCreateDesktop(&bad_tray) == NULL);
    CHECK(st_neg.addref_calls == 0);

    /* Non-executable RW slot pointer rejected before AddRef */
    const void *rw_vtbl[7];
    memcpy(rw_vtbl, g_guest_tray_vtbl, sizeof(rw_vtbl));
    rw_vtbl[5] = pages + 64;
    bad_tray.vtbl = rw_vtbl;
    CHECK(g_SHCreateDesktop(&bad_tray) == NULL);
    CHECK(st_neg.addref_calls == 0);

    /* Mid-flight vtable page reprotected to PAGE_NOACCESS inside GetTrayWindow */
    uint8_t *mut_vtbl = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE
    );
    CHECK(mut_vtbl != NULL);
    memcpy(mut_vtbl, g_guest_tray_vtbl, sizeof(g_guest_tray_vtbl));
    GuestTrayState st_corrupt;
    init_tray_state(&st_corrupt, tray_hwnd);
    st_corrupt.corrupt_vtbl_page_in_get_tray = mut_vtbl;
    GuestDeskTray corrupt_tray = { (const void *const *)mut_vtbl, &st_corrupt };
    CHECK(g_SHCreateDesktop(&corrupt_tray) == NULL);
    CHECK(p_GetShellWindow() == NULL && p_GetProgmanWindow() == NULL);
    CHECK(VirtualProtect(mut_vtbl, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
    CHECK(VirtualFree(mut_vtbl, 0, MEM_RELEASE));

    /* Unaligned (+1) IDeskTray object AND unaligned (+1) vtable succeed */
    uint8_t *unaligned_vtbl = pages + 1;
    memcpy(unaligned_vtbl, g_guest_tray_vtbl, sizeof(g_guest_tray_vtbl));
    uint8_t *unaligned_obj = pages + 129;
    GuestTrayState st_unaligned;
    init_tray_state(&st_unaligned, tray_hwnd);
    GuestDeskTray tmp_obj = { (const void *const *)unaligned_vtbl, &st_unaligned };
    memcpy(unaligned_obj, &tmp_obj, sizeof(tmp_obj));

    HANDLE h_unaligned = g_SHCreateDesktop(unaligned_obj);
    CHECK(h_unaligned != NULL);
    p_SendMessageW(st_unaligned.desktop_hwnd, WM_NCDESTROY, 0, 0);
    CHECK(p_GetShellWindow() == st_unaligned.desktop_hwnd);
    CHECK(!p_PeekMessageW(&qmsg, NULL, G_WM_QUIT, G_WM_QUIT, G_PM_REMOVE));
    p_PostQuitMessage(0);
    CHECK(g_SHDesktopMessageLoop(h_unaligned) == TRUE);
    CHECK(st_unaligned.refs == 1 && st_unaligned.release_calls == 1);
    CHECK(!p_IsWindow(st_unaligned.desktop_hwnd));
    CHECK(p_GetShellWindow() == NULL && p_GetProgmanWindow() == NULL);
    drain_messages();

    /* A thread that never enters the loop must still relinquish the shell. */
    init_tray_state(&st_neg, tray_hwnd);
    th = CreateThread(NULL, 0, abandon_desktop, &tray_neg, 0, NULL);
    CHECK(th && WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(th));
    CHECK(st_neg.set_desktop_calls == 1 && st_neg.set_desktop_null_calls == 1);
    CHECK(st_neg.refs == 1 && st_neg.release_calls == 1);
    CHECK(p_GetShellWindow() == NULL && p_GetProgmanWindow() == NULL);
    CHECK(!p_PeekMessageW(&qmsg, NULL, G_WM_QUIT, G_WM_QUIT, G_PM_REMOVE));

    /* Foreign `"Progman"` class collision rejected cleanly */
    p_UnregisterClassW(L"Progman", NULL);
    WNDCLASSW fwc;
    memset(&fwc, 0, sizeof(fwc));
    fwc.lpfnWndProc = guest_tray_wnd_proc;
    fwc.lpszClassName = L"Progman";
    CHECK(p_RegisterClassW(&fwc) != 0);
    init_tray_state(&st_neg, tray_hwnd);
    SetLastError(0);
    CHECK(g_SHCreateDesktop(&tray_neg) == NULL);
    CHECK(GetLastError() == G_ERROR_CLASS_ALREADY_EXISTS);
    CHECK(st_neg.refs == 1);
    CHECK(p_UnregisterClassW(L"Progman", NULL));

    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    CHECK(p_DestroyWindow(tray_hwnd));
    CHECK(p_UnregisterClassW(L"ZeroDesktop325GuestTray", NULL));
    CHECK(FreeLibrary(user32));
    CHECK(FreeLibrary(shdocvw));
    puts("PASS zero_desktop325");
    return 0;
}
