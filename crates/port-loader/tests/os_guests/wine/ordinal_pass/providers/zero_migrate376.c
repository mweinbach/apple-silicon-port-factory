// Verified Win64 dynamic guest test for shell window monitor/work-area
// migration syscall (win32u/migrate376.rs) and direct user32 wrapper:
//   - win32u!NtUserShellMigrateWindow
//   - user32!ShellMigrateWindow (named + ordinal #2664)
//
// Retail Win64 evidence:
// - Windows 11 10.0.26100.863 win32kfull.sys + win32kfull.pdb:
//   - NtUserShellMigrateWindow (0x2a79c0): 3-arg (hwnd, hmon, requestId) ->
//     IAMThreadAccessGranted (5) -> ValidateHwndIAM + _IsTopLevelWindow +
//     cross-thread target (87) -> IsHungWindow / IsGhostWindowClass (5023) ->
//     ValidateHmonitor (87) -> async target-thread queue (QEVENT 0x1b, type 1).
//   - ShellWindowPos::xxxProcessPositionEvent (0x2c59c0): migrates owned
//     top-level popups (GetRootOwner == target) before migrating target via
//     AdvancedWindowPos::xxxMigrateWindow (0x2da2d4) -> 0x265124 / 0x269894 ->
//     0x16f968 / 0x16fa70 / 0x2d7ef8 / 0x2d7fd0.
// - Windows 11 10.0.26100.712 user32.dll + Wine 12 user32.spec:
//   - ShellMigrateWindow (#2664, 0x75950): direct jmp to win32u.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INVALID_STATE
#define ERROR_INVALID_STATE 5023u
#endif
#ifndef HWND_TOP
#define HWND_TOP ((HWND)(uintptr_t)0u)
#endif
#ifndef HWND_MESSAGE
#define HWND_MESSAGE ((HWND)(intptr_t)-3)
#endif
#ifndef GW_HWNDNEXT
#define GW_HWNDNEXT 2u
#endif
#ifndef PM_NOREMOVE
#define PM_NOREMOVE 0x0000u
#endif
#ifndef WM_WINDOWPOSCHANGING
#define WM_WINDOWPOSCHANGING 0x0046u
#endif
#ifndef SWP_NOSIZE
#define SWP_NOSIZE 0x0001u
#endif
#ifndef SWP_NOMOVE
#define SWP_NOMOVE 0x0002u
#endif
#ifndef SWP_NOACTIVATE
#define SWP_NOACTIVATE 0x0010u
#endif
#ifndef SW_MAXIMIZE
#define SW_MAXIMIZE 3
#endif
#ifndef SW_MINIMIZE
#define SW_MINIMIZE 6
#endif
#ifndef SW_RESTORE
#define SW_RESTORE 9
#endif
#ifndef MONITOR_DEFAULTTONEAREST
#define MONITOR_DEFAULTTONEAREST 2u
#endif

typedef LONG    (WINAPI *PFN_NtUserSetMonitorWorkArea)(HMONITOR, const RECT *);
typedef BOOL    (WINAPI *PFN_NtUserSetShellWindowEx)(HWND, HWND);
typedef BOOL    (WINAPI *PFN_NtUserAcquireIAMKey)(uint64_t *);
typedef BOOL    (WINAPI *PFN_NtUserEnableIAMAccess)(const uint64_t *, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserRegisterGhostWindow)(HWND, HWND);
typedef BOOL    (WINAPI *PFN_NtUserShellSetWindowPos)(HWND, HWND, const RECT *, ULONG, ULONG, ULONG);
typedef BOOL    (WINAPI *PFN_ShellMigrateWindow)(HWND, HMONITOR, ULONG);

typedef ATOM     (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL     (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT  (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL     (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef BOOL     (WINAPI *PFN_ShowWindow)(HWND, int);
typedef BOOL     (WINAPI *PFN_SetWindowPos)(HWND, HWND, int, int, int, int, UINT);
typedef HWND     (WINAPI *PFN_GetDesktopWindow)(void);
typedef HWND     (WINAPI *PFN_GetTopWindow)(HWND);
typedef HWND     (WINAPI *PFN_GetWindow)(HWND, UINT);
typedef BOOL     (WINAPI *PFN_GetWindowRect)(HWND, LPRECT);
typedef BOOL     (WINAPI *PFN_GetWindowPlacement)(HWND, WINDOWPLACEMENT *);
typedef BOOL     (WINAPI *PFN_IsIconic)(HWND);
typedef BOOL     (WINAPI *PFN_IsZoomed)(HWND);
typedef BOOL     (WINAPI *PFN_IsWindowArranged)(HWND);
typedef HWND     (WINAPI *PFN_SetActiveWindow)(HWND);
typedef HWND     (WINAPI *PFN_GetForegroundWindow)(void);
typedef void *   (WINAPI *PFN_SetThreadDpiAwarenessContext)(void *);
typedef HMONITOR (WINAPI *PFN_MonitorFromWindow)(HWND, DWORD);
typedef BOOL     (WINAPI *PFN_GetMonitorInfoW)(HMONITOR, LPMONITORINFO);

static PFN_DefWindowProcW g_def_wndproc = NULL;
static PFN_GetTopWindow   g_get_top_window = NULL;
static PFN_GetWindow      g_get_window = NULL;
static PFN_DestroyWindow  g_destroy_window = NULL;

// Hook modes:
//   0 = pass through
//   1 = hijack WM_WINDOWPOSCHANGING rect on g_hook_target
//   2 = signal g_ev_revoke_req and wait on g_ev_revoke_done during WM_WINDOWPOSCHANGING
//   3 = destroy g_hook_aux during g_hook_target WM_WINDOWPOSCHANGING
//   4 = record unique HWNDs hitting WM_WINDOWPOSCHANGING in g_order_log[0..3]
static volatile LONG g_hook_mode = 0;
static HWND          g_hook_target = NULL;
static HWND          g_hook_aux = NULL;
static volatile LONG g_hook_hits = 0;
static RECT          g_hijack_rect = { 0, 0, 0, 0 };
static HANDLE        g_ev_revoke_req = NULL;
static HANDLE        g_ev_revoke_done = NULL;
static HWND          g_order_log[3] = { NULL, NULL, NULL };

static LRESULT CALLBACK migrate_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    LONG mode = InterlockedCompareExchange(&g_hook_mode, 0, 0);
    if (mode != 0 && msg == WM_WINDOWPOSCHANGING) {
        if (mode == 1 && hwnd == g_hook_target) {
            WINDOWPOS *wpos = (WINDOWPOS *)lp;
            if (wpos != NULL && (wpos->flags & SWP_NOMOVE) == 0u) {
                wpos->flags &= ~SWP_NOSIZE;
                wpos->x  = g_hijack_rect.left;
                wpos->y  = g_hijack_rect.top;
                wpos->cx = g_hijack_rect.right - g_hijack_rect.left;
                wpos->cy = g_hijack_rect.bottom - g_hijack_rect.top;
                InterlockedIncrement(&g_hook_hits);
            }
        } else if (mode == 2 && hwnd == g_hook_target) {
            InterlockedExchange(&g_hook_mode, 0);
            InterlockedIncrement(&g_hook_hits);
            if (g_ev_revoke_req != NULL) {
                SetEvent(g_ev_revoke_req);
            }
            if (g_ev_revoke_done != NULL) {
                WaitForSingleObject(g_ev_revoke_done, 2000u);
            }
        } else if (mode == 3 && hwnd == g_hook_target) {
            InterlockedExchange(&g_hook_mode, 0);
            InterlockedIncrement(&g_hook_hits);
            if (g_hook_aux != NULL && g_destroy_window != NULL) {
                g_destroy_window(g_hook_aux);
            }
        } else if (mode == 4) {
            for (int i = 0; i < 3; ++i) {
                if (g_order_log[i] == hwnd) {
                    break;
                }
                if (g_order_log[i] == NULL) {
                    g_order_log[i] = hwnd;
                    break;
                }
            }
        }
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static int rect_eq(const RECT *a, const RECT *b) {
    return a->left == b->left && a->top == b->top
        && a->right == b->right && a->bottom == b->bottom;
}

static int zorder_above(HWND higher, HWND lower) {
    int saw_higher = 0;
    for (HWND cur = g_get_top_window(NULL); cur != NULL; cur = g_get_window(cur, GW_HWNDNEXT)) {
        if (cur == higher) {
            saw_higher = 1;
        } else if (cur == lower) {
            return saw_higher;
        }
    }
    return 0;
}

typedef struct {
    PFN_CreateWindowExW           fn_create;
    PFN_DestroyWindow             fn_destroy;
    PFN_PeekMessageW              fn_peek;
    PFN_ShowWindow                fn_show;
    PFN_SetWindowPos              fn_swp;
    PFN_NtUserRegisterGhostWindow fn_reg_ghost;
    HINSTANCE                     hinst;
    const wchar_t                *cls;
    RECT                          orig_work;
    RECT                          shrunk_work;
    HANDLE                        ev_ready;
    HANDLE                        ev_cmd;
    HANDLE                        ev_done;
    volatile LONG                 cmd;
    HWND                          target;
    HWND                          popup1;
    HWND                          popup2;
    HWND                          anchor;
    HWND                          oversize_res;
    HWND                          oversize_fixed;
    HWND                          min_win;
    HWND                          min_arr;
    HWND                          max_win;
    HWND                          child;
    HWND                          msg_only;
    HWND                          ghost;
    HWND                          hung_dummy;
    volatile int                  failed;
} WorkerCtx;

static void worker_drain(PFN_PeekMessageW fn_peek) {
    MSG msg;
    fn_peek(&msg, NULL, 0u, 0u, PM_NOREMOVE);
}

static DWORD WINAPI worker_proc(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    ctx->failed = 0;
    int sw = ctx->shrunk_work.right - ctx->shrunk_work.left;
    int sh = ctx->shrunk_work.bottom - ctx->shrunk_work.top;

    ctx->target = ctx->fn_create(
        0u, ctx->cls, NULL, WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        ctx->shrunk_work.right - 60, ctx->shrunk_work.bottom - 50, 200, 140,
        NULL, NULL, ctx->hinst, NULL);
    ctx->popup1 = ctx->fn_create(
        0u, ctx->cls, NULL, WS_POPUP | WS_BORDER | WS_VISIBLE,
        ctx->orig_work.left + 8, ctx->orig_work.top + 8, 120, 80,
        ctx->target, NULL, ctx->hinst, NULL);
    ctx->popup2 = ctx->fn_create(
        0u, ctx->cls, NULL, WS_POPUP | WS_BORDER | WS_VISIBLE,
        ctx->shrunk_work.right - 30, ctx->shrunk_work.bottom - 20, 100, 70,
        ctx->popup1, NULL, ctx->hinst, NULL);
    ctx->anchor = ctx->fn_create(
        0u, ctx->cls, NULL, WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        ctx->orig_work.left + 12, ctx->orig_work.top + 12, 160, 100,
        NULL, NULL, ctx->hinst, NULL);
    ctx->oversize_res = ctx->fn_create(
        0u, ctx->cls, NULL, WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        ctx->orig_work.left + 10, ctx->orig_work.top + 10, sw + 60, sh + 50,
        NULL, NULL, ctx->hinst, NULL);
    ctx->oversize_fixed = ctx->fn_create(
        0u, ctx->cls, NULL, WS_POPUP | WS_BORDER | WS_VISIBLE,
        ctx->orig_work.left + 10, ctx->orig_work.top + 10, sw + 40, sh + 40,
        NULL, NULL, ctx->hinst, NULL);
    ctx->min_win = ctx->fn_create(
        0u, ctx->cls, NULL, WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        ctx->shrunk_work.right - 50, ctx->shrunk_work.bottom - 40, 180, 120,
        NULL, NULL, ctx->hinst, NULL);
    ctx->min_arr = ctx->fn_create(
        0u, ctx->cls, NULL, WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        ctx->shrunk_work.right - 50, ctx->shrunk_work.bottom - 40, 180, 120,
        NULL, NULL, ctx->hinst, NULL);
    ctx->max_win = ctx->fn_create(
        0u, ctx->cls, NULL, WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        ctx->shrunk_work.right - 50, ctx->shrunk_work.bottom - 40, 180, 120,
        NULL, NULL, ctx->hinst, NULL);
    ctx->child = ctx->fn_create(
        0u, ctx->cls, NULL, WS_CHILD | WS_VISIBLE,
        0, 0, 40, 40, ctx->target, NULL, ctx->hinst, NULL);
    ctx->msg_only = ctx->fn_create(
        0u, ctx->cls, NULL, WS_POPUP,
        0, 0, 16, 16, HWND_MESSAGE, NULL, ctx->hinst, NULL);
    ctx->ghost = ctx->fn_create(
        0u, ctx->cls, NULL, WS_POPUP,
        0, 0, 40, 40, NULL, NULL, ctx->hinst, NULL);
    ctx->hung_dummy = ctx->fn_create(
        0u, ctx->cls, NULL, WS_POPUP,
        0, 0, 40, 40, NULL, NULL, ctx->hinst, NULL);

    if (!ctx->target || !ctx->popup1 || !ctx->popup2 || !ctx->anchor
        || !ctx->oversize_res || !ctx->oversize_fixed || !ctx->min_win
        || !ctx->min_arr || !ctx->max_win || !ctx->child || !ctx->msg_only
        || !ctx->ghost || !ctx->hung_dummy) {
        ctx->failed = 1;
        SetEvent(ctx->ev_ready);
        return 1u;
    }
    if (ctx->fn_reg_ghost(ctx->ghost, ctx->hung_dummy) != TRUE) {
        ctx->failed = 2;
        SetEvent(ctx->ev_ready);
        return 2u;
    }

    ctx->fn_show(ctx->min_win, SW_MINIMIZE);
    ctx->fn_show(ctx->max_win, SW_MAXIMIZE);
    ctx->fn_swp(ctx->anchor, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    worker_drain(ctx->fn_peek);
    SetEvent(ctx->ev_ready);

    for (;;) {
        if (WaitForSingleObject(ctx->ev_cmd, 5000u) != WAIT_OBJECT_0) {
            ctx->failed = 3;
            break;
        }
        LONG cmd = InterlockedCompareExchange(&ctx->cmd, 0, 0);
        if (cmd == 2) {
            ctx->fn_show(ctx->min_win, SW_RESTORE);
        } else if (cmd == 3) {
            ctx->fn_show(ctx->max_win, SW_RESTORE);
        } else if (cmd == 4) {
            ctx->fn_show(ctx->min_arr, SW_MINIMIZE);
        } else if (cmd == 5) {
            ctx->fn_show(ctx->min_arr, SW_RESTORE);
        } else {
            worker_drain(ctx->fn_peek);
        }
        SetEvent(ctx->ev_done);
        if (cmd == 0) {
            break;
        }
    }

    HWND cleanup[12] = {
        ctx->ghost, ctx->hung_dummy, ctx->msg_only, ctx->max_win,
        ctx->min_arr, ctx->min_win, ctx->oversize_fixed, ctx->oversize_res,
        ctx->anchor, ctx->popup2, ctx->popup1, ctx->target
    };
    for (int i = 0; i < 12; ++i) {
        if (cleanup[i] != NULL) {
            ctx->fn_destroy(cleanup[i]);
        }
    }
    return (DWORD)ctx->failed;
}

static BOOL wait_with_sent(HANDLE event, PFN_PeekMessageW peek) {
    DWORD start = GetTickCount();
    do {
        DWORD w = WaitForSingleObject(event, 5u);
        if (w != WAIT_TIMEOUT) return w == WAIT_OBJECT_0;
        MSG msg;
        peek(&msg, NULL, 0u, 0u, PM_NOREMOVE);
    } while (GetTickCount() - start < 5000u);
    return FALSE;
}

static int run_worker_cmd(WorkerCtx *ctx, LONG cmd) {
    InterlockedExchange(&ctx->cmd, cmd);
    CHECK(SetEvent(ctx->ev_cmd) == TRUE);
    CHECK(wait_with_sent(ctx->ev_done, ctx->fn_peek));
    return 0;
}

int main(void) {
    HMODULE k32  = GetModuleHandleA("kernel32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(k32 != NULL && w32u != NULL && u32 != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserSetShellWindowEx, PFN_NtUserSetShellWindowEx);
    BIND(w32u, NtUserAcquireIAMKey, PFN_NtUserAcquireIAMKey);
    BIND(w32u, NtUserEnableIAMAccess, PFN_NtUserEnableIAMAccess);
    BIND(w32u, NtUserRegisterGhostWindow, PFN_NtUserRegisterGhostWindow);
    BIND(w32u, NtUserSetMonitorWorkArea, PFN_NtUserSetMonitorWorkArea);
    BIND(w32u, NtUserShellSetWindowPos, PFN_NtUserShellSetWindowPos);
    BIND(w32u, NtUserShellMigrateWindow, PFN_ShellMigrateWindow);

    // Wine 12 user32.spec declares ShellMigrateWindow at ordinal #2664.
    PFN_ShellMigrateWindow pUserMigrateByName =
        (PFN_ShellMigrateWindow)(void *)GetProcAddress(u32, "ShellMigrateWindow");
    PFN_ShellMigrateWindow pUserMigrateByOrd =
        (PFN_ShellMigrateWindow)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2664));
    CHECK(pUserMigrateByName != NULL);
    CHECK(pUserMigrateByOrd == pUserMigrateByName);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, ShowWindow, PFN_ShowWindow);
    BIND(u32, SetWindowPos, PFN_SetWindowPos);
    BIND(u32, GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(u32, GetTopWindow, PFN_GetTopWindow);
    BIND(u32, GetWindow, PFN_GetWindow);
    BIND(u32, GetWindowRect, PFN_GetWindowRect);
    BIND(u32, GetWindowPlacement, PFN_GetWindowPlacement);
    BIND(u32, IsIconic, PFN_IsIconic);
    BIND(u32, IsZoomed, PFN_IsZoomed);
    BIND(u32, IsWindowArranged, PFN_IsWindowArranged);
    BIND(u32, SetActiveWindow, PFN_SetActiveWindow);
    BIND(u32, GetForegroundWindow, PFN_GetForegroundWindow);
    BIND(u32, SetThreadDpiAwarenessContext, PFN_SetThreadDpiAwarenessContext);
    BIND(u32, MonitorFromWindow, PFN_MonitorFromWindow);
    BIND(u32, GetMonitorInfoW, PFN_GetMonitorInfoW);

    g_def_wndproc    = pDefWindowProcW;
    g_get_top_window = pGetTopWindow;
    g_get_window     = pGetWindow;
    g_destroy_window = pDestroyWindow;

    HINSTANCE hinst = GetModuleHandleW(NULL);
    const wchar_t *kClass = L"zero_migrate376_cls";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = migrate_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND shell = pCreateWindowExW(
        0u, kClass, NULL, WS_POPUP | WS_VISIBLE,
        0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND same_thread = pCreateWindowExW(
        0u, kClass, NULL, WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        20, 20, 200, 160, NULL, NULL, hinst, NULL);
    CHECK(shell != NULL && same_thread != NULL);

    HMONITOR hmon = pMonitorFromWindow(shell, MONITOR_DEFAULTTONEAREST);
    CHECK(hmon != NULL);
    MONITORINFO mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = sizeof(mi);
    CHECK(pGetMonitorInfoW(hmon, &mi) == TRUE);

    RECT orig_work = mi.rcWork;
    int ww = orig_work.right - orig_work.left;
    int wh = orig_work.bottom - orig_work.top;
    int inset_x = ww / 6;
    if (inset_x < 60) inset_x = 60;
    int inset_y = wh / 6;
    if (inset_y < 50) inset_y = 50;
    RECT shrunk_work = {
        orig_work.left + inset_x,
        orig_work.top + inset_y,
        orig_work.right - inset_x,
        orig_work.bottom - inset_y
    };
    int sw = shrunk_work.right - shrunk_work.left;
    int sh = shrunk_work.bottom - shrunk_work.top;
    CHECK(sw >= 260 && sh >= 200);
    int orig_snap_w = ww / 2;
    if (orig_snap_w > sw - 40) orig_snap_w = sw - 40;
    CHECK(orig_snap_w > 0);

    g_ev_revoke_req  = CreateEventA(NULL, FALSE, FALSE, NULL);
    g_ev_revoke_done = CreateEventA(NULL, FALSE, FALSE, NULL);
    CHECK(g_ev_revoke_req != NULL && g_ev_revoke_done != NULL);

    WorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.fn_create    = pCreateWindowExW;
    wctx.fn_destroy   = pDestroyWindow;
    wctx.fn_peek      = pPeekMessageW;
    wctx.fn_show      = pShowWindow;
    wctx.fn_swp       = pSetWindowPos;
    wctx.fn_reg_ghost = pNtUserRegisterGhostWindow;
    wctx.hinst        = hinst;
    wctx.cls          = kClass;
    wctx.orig_work    = orig_work;
    wctx.shrunk_work  = shrunk_work;
    wctx.ev_ready     = CreateEventA(NULL, FALSE, FALSE, NULL);
    wctx.ev_cmd       = CreateEventA(NULL, FALSE, FALSE, NULL);
    wctx.ev_done      = CreateEventA(NULL, FALSE, FALSE, NULL);
    CHECK(wctx.ev_ready != NULL && wctx.ev_cmd != NULL && wctx.ev_done != NULL);

    HANDLE worker = CreateThread(NULL, 0, worker_proc, &wctx, 0, NULL);
    CHECK(worker != NULL);
    CHECK(wait_with_sent(wctx.ev_ready, pPeekMessageW));
    CHECK(wctx.failed == 0);

    // 1. Pre-IAM gate -> ERROR_ACCESS_DENIED even on bad args (both win32u and user32 #2664).
    SetLastError(0u);
    CHECK(pNtUserShellMigrateWindow(NULL, NULL, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0u);
    CHECK(pUserMigrateByOrd(wctx.target, hmon, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Register shell window and acquire/enable IAM.
    CHECK(pNtUserSetShellWindowEx(shell, shell) == TRUE);
    uint64_t iam_key = 0u;
    CHECK(pNtUserAcquireIAMKey(&iam_key) == TRUE);
    CHECK(iam_key != 0u);
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);

    // Arrange min_arr on orig_work and minimize it before shrinking work area.
    void *saved_dpi = pSetThreadDpiAwarenessContext((void *)(intptr_t)-4);
    CHECK(saved_dpi != NULL);
    RECT orig_snap = { orig_work.left, orig_work.top, orig_work.left + orig_snap_w, orig_work.bottom };
    CHECK(pNtUserShellSetWindowPos(wctx.min_arr, NULL, &orig_snap, 3u, 0x01u, 1u) == TRUE);
    CHECK(run_worker_cmd(&wctx, 1) == 0);
    CHECK(pIsWindowArranged(wctx.min_arr) == TRUE);
    CHECK(run_worker_cmd(&wctx, 4) == 0);
    CHECK(pIsIconic(wctx.min_arr) == TRUE);

    // 2. Invalid HWND / non-top-level / same-thread -> ERROR_INVALID_PARAMETER.
    HWND bad_hwnds[6] = {
        NULL,
        (HWND)(uintptr_t)0x12345678u,
        pGetDesktopWindow(),
        wctx.child,
        wctx.msg_only,
        same_thread
    };
    for (int i = 0; i < 6; ++i) {
        SetLastError(0u);
        CHECK(pUserMigrateByOrd(bad_hwnds[i], hmon, 1u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    // 3. Ghost window -> ERROR_INVALID_STATE (5023).
    SetLastError(0u);
    CHECK(pNtUserShellMigrateWindow(wctx.ghost, hmon, 2u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    // 4. Invalid HMONITOR -> ERROR_INVALID_PARAMETER (87).
    HMONITOR bad_mons[3] = {
        NULL,
        (HMONITOR)(uintptr_t)0x1234u,
        (HMONITOR)(uintptr_t)0x10009990u
    };
    for (int i = 0; i < 3; ++i) {
        SetLastError(0u);
        CHECK(pUserMigrateByName(wctx.target, bad_mons[i], 3u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    // 5. Shrink monitor work area via NtUserSetMonitorWorkArea.
    CHECK(pNtUserSetMonitorWorkArea(hmon, &shrunk_work) == 0);

    RECT anchor_before, max_before, rc;
    CHECK(pGetWindowRect(wctx.anchor, &anchor_before) == TRUE);
    CHECK(pGetWindowRect(wctx.max_win, &max_before) == TRUE);
    pSetActiveWindow(same_thread);
    CHECK(pGetForegroundWindow() == same_thread);
    CHECK(zorder_above(wctx.anchor, wctx.target));

    // 6. Verify ShellMigrateWindow does NOT require Per-Monitor DPI awareness on
    //    caller thread; migrate normal target + popup1 + chained popup2 via #2664.
    void *prev_dpi = pSetThreadDpiAwarenessContext((void *)(intptr_t)-1);
    CHECK(prev_dpi != NULL);
    g_order_log[0] = NULL;
    g_order_log[1] = NULL;
    g_order_log[2] = NULL;
    InterlockedExchange(&g_hook_mode, 4);
    SetLastError(0x37600001u);
    CHECK(pUserMigrateByOrd(wctx.target, hmon, 0x37601001u) == TRUE);
    CHECK(GetLastError() == 0x37600001u);
    CHECK(run_worker_cmd(&wctx, 1) == 0);
    InterlockedExchange(&g_hook_mode, 0);
    pSetThreadDpiAwarenessContext(prev_dpi);

    CHECK((g_order_log[0] == wctx.popup1 && g_order_log[1] == wctx.popup2)
       || (g_order_log[0] == wctx.popup2 && g_order_log[1] == wctx.popup1));
    CHECK(g_order_log[2] == wctx.target);

    RECT exp_target = { shrunk_work.right - 200, shrunk_work.bottom - 140, shrunk_work.right, shrunk_work.bottom };
    RECT exp_popup1 = { shrunk_work.left, shrunk_work.top, shrunk_work.left + 120, shrunk_work.top + 80 };
    RECT exp_popup2 = { shrunk_work.right - 100, shrunk_work.bottom - 70, shrunk_work.right, shrunk_work.bottom };
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &exp_target));
    CHECK(pGetWindowRect(wctx.popup1, &rc) == TRUE && rect_eq(&rc, &exp_popup1));
    CHECK(pGetWindowRect(wctx.popup2, &rc) == TRUE && rect_eq(&rc, &exp_popup2));
    CHECK(pGetWindowRect(wctx.anchor, &rc) == TRUE && rect_eq(&rc, &anchor_before));
    CHECK(zorder_above(wctx.anchor, wctx.target));
    CHECK(pGetForegroundWindow() == same_thread);

    // 7. Oversized resizable -> clamped + 1px inset; oversized fixed -> anchored unshrunk.
    CHECK(pNtUserShellMigrateWindow(wctx.oversize_res, hmon, 0x37601002u) == TRUE);
    CHECK(pUserMigrateByName(wctx.oversize_fixed, hmon, 0x37601003u) == TRUE);
    CHECK(run_worker_cmd(&wctx, 1) == 0);
    RECT exp_over_res = { shrunk_work.left + 1, shrunk_work.top + 1, shrunk_work.right - 1, shrunk_work.bottom - 1 };
    RECT exp_over_fix = { shrunk_work.left, shrunk_work.top, shrunk_work.left + sw + 40, shrunk_work.top + sh + 40 };
    CHECK(pGetWindowRect(wctx.oversize_res, &rc) == TRUE && rect_eq(&rc, &exp_over_res));
    CHECK(pGetWindowRect(wctx.oversize_fixed, &rc) == TRUE && rect_eq(&rc, &exp_over_fix));

    // 8. Minimized window: stays iconic, migrates normal rect (GetWindowPlacement + SW_RESTORE).
    CHECK(pIsIconic(wctx.min_win) == TRUE);
    CHECK(pNtUserShellMigrateWindow(wctx.min_win, hmon, 0x37601004u) == TRUE);
    CHECK(run_worker_cmd(&wctx, 1) == 0);
    CHECK(pIsIconic(wctx.min_win) == TRUE);
    WINDOWPLACEMENT wp;
    memset(&wp, 0, sizeof(wp));
    wp.length = sizeof(wp);
    CHECK(pGetWindowPlacement(wctx.min_win, &wp) == TRUE);
    RECT exp_wp_norm = { sw - 180, sh - 120, sw, sh };
    CHECK(rect_eq(&wp.rcNormalPosition, &exp_wp_norm));
    CHECK(run_worker_cmd(&wctx, 2) == 0);
    CHECK(pIsIconic(wctx.min_win) == FALSE);
    RECT exp_restored = { shrunk_work.right - 180, shrunk_work.bottom - 120, shrunk_work.right, shrunk_work.bottom };
    CHECK(pGetWindowRect(wctx.min_win, &rc) == TRUE && rect_eq(&rc, &exp_restored));

    // 9. Maximized window: stays zoomed, shrinks to shrunk_work, migrates normal rect.
    CHECK(pIsZoomed(wctx.max_win) == TRUE);
    CHECK(pUserMigrateByOrd(wctx.max_win, hmon, 0x37601005u) == TRUE);
    CHECK(run_worker_cmd(&wctx, 1) == 0);
    CHECK(pIsZoomed(wctx.max_win) == TRUE);
    CHECK(pGetWindowRect(wctx.max_win, &rc) == TRUE);
    CHECK((rc.right - rc.left) < (max_before.right - max_before.left));
    CHECK((rc.bottom - rc.top) < (max_before.bottom - max_before.top));
    CHECK(rc.left > max_before.left && rc.top > max_before.top);
    memset(&wp, 0, sizeof(wp));
    wp.length = sizeof(wp);
    CHECK(pGetWindowPlacement(wctx.max_win, &wp) == TRUE);
    CHECK(rect_eq(&wp.rcNormalPosition, &exp_wp_norm));
    CHECK(run_worker_cmd(&wctx, 3) == 0);
    CHECK(pIsZoomed(wctx.max_win) == FALSE);
    CHECK(pGetWindowRect(wctx.max_win, &rc) == TRUE && rect_eq(&rc, &exp_restored));

    // 10. Minimized-while-arranged: migrates both normal and arranged rects.
    CHECK(pIsIconic(wctx.min_arr) == TRUE);
    CHECK(pNtUserShellMigrateWindow(wctx.min_arr, hmon, 0x37601006u) == TRUE);
    CHECK(run_worker_cmd(&wctx, 1) == 0);
    CHECK(pIsIconic(wctx.min_arr) == TRUE);
    memset(&wp, 0, sizeof(wp));
    wp.length = sizeof(wp);
    CHECK(pGetWindowPlacement(wctx.min_arr, &wp) == TRUE);
    CHECK(rect_eq(&wp.rcNormalPosition, &exp_wp_norm));
    CHECK(run_worker_cmd(&wctx, 5) == 0);
    CHECK(pIsIconic(wctx.min_arr) == FALSE);
    CHECK(pIsWindowArranged(wctx.min_arr) == TRUE);
    RECT exp_min_arr = { shrunk_work.left, shrunk_work.top, shrunk_work.left + orig_snap_w, shrunk_work.bottom };
    CHECK(pGetWindowRect(wctx.min_arr, &rc) == TRUE && rect_eq(&rc, &exp_min_arr));
    CHECK(run_worker_cmd(&wctx, 5) == 0);
    CHECK(pIsWindowArranged(wctx.min_arr) == FALSE);
    CHECK(pGetWindowRect(wctx.min_arr, &rc) == TRUE && rect_eq(&rc, &exp_restored));

    // 11. Callback WM_WINDOWPOSCHANGING geometry hijack respected.
    g_hijack_rect.left   = shrunk_work.left + 15;
    g_hijack_rect.top    = shrunk_work.top + 18;
    g_hijack_rect.right  = shrunk_work.left + 190;
    g_hijack_rect.bottom = shrunk_work.top + 143;
    InterlockedExchange(&g_hook_hits, 0);
    g_hook_target = wctx.anchor;
    InterlockedExchange(&g_hook_mode, 1);
    CHECK(pNtUserShellMigrateWindow(wctx.anchor, hmon, 0x37601007u) == TRUE);
    CHECK(run_worker_cmd(&wctx, 1) == 0);
    InterlockedExchange(&g_hook_mode, 0);
    CHECK(InterlockedCompareExchange(&g_hook_hits, 0, 0) == 1);
    CHECK(pGetWindowRect(wctx.anchor, &rc) == TRUE && rect_eq(&rc, &g_hijack_rect));

    // 12. Further shrink work area; queued migration dropped when IAM revoked before pump.
    RECT shrunk2 = {
        shrunk_work.left + 20,
        shrunk_work.top + 20,
        shrunk_work.right - 20,
        shrunk_work.bottom - 20
    };
    CHECK(pNtUserSetMonitorWorkArea(hmon, &shrunk2) == 0);
    RECT pre_revoke;
    CHECK(pGetWindowRect(wctx.min_win, &pre_revoke) == TRUE);
    CHECK(pNtUserShellMigrateWindow(wctx.min_win, hmon, 0x37601008u) == TRUE);
    CHECK(pNtUserEnableIAMAccess(&iam_key, FALSE) == TRUE);
    CHECK(run_worker_cmd(&wctx, 1) == 0);
    CHECK(pGetWindowRect(wctx.min_win, &rc) == TRUE && rect_eq(&rc, &pre_revoke));
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);

    // 13. Mid-flight IAM revocation inside popup1 WM_WINDOWPOSCHANGING aborts target!
    RECT target_before_mid;
    CHECK(pGetWindowRect(wctx.target, &target_before_mid) == TRUE);
    InterlockedExchange(&g_hook_hits, 0);
    g_hook_target = wctx.popup1;
    InterlockedExchange(&g_hook_mode, 2);
    CHECK(pNtUserShellMigrateWindow(wctx.target, hmon, 0x37601009u) == TRUE);
    InterlockedExchange(&wctx.cmd, 1);
    CHECK(SetEvent(wctx.ev_cmd) == TRUE);
    CHECK(wait_with_sent(g_ev_revoke_req, pPeekMessageW));
    CHECK(pNtUserEnableIAMAccess(&iam_key, FALSE) == TRUE);
    CHECK(SetEvent(g_ev_revoke_done) == TRUE);
    CHECK(wait_with_sent(wctx.ev_done, pPeekMessageW));
    InterlockedExchange(&g_hook_mode, 0);
    CHECK(InterlockedCompareExchange(&g_hook_hits, 0, 0) == 1);
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &target_before_mid));
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);

    // 14. Callback destroying target during popup1 migration exits safely.
    InterlockedExchange(&g_hook_hits, 0);
    g_hook_target = wctx.popup1;
    g_hook_aux    = wctx.target;
    InterlockedExchange(&g_hook_mode, 3);
    CHECK(pNtUserShellMigrateWindow(wctx.target, hmon, 0x3760100au) == TRUE);
    CHECK(run_worker_cmd(&wctx, 1) == 0);
    InterlockedExchange(&g_hook_mode, 0);
    CHECK(InterlockedCompareExchange(&g_hook_hits, 0, 0) == 1);
    CHECK(pGetWindowRect(wctx.target, &rc) == FALSE);

    // 15. Shell replacement invalidates desktop generation for queued migration.
    RECT max_before_stale;
    CHECK(pGetWindowRect(wctx.max_win, &max_before_stale) == TRUE);
    CHECK(pUserMigrateByOrd(wctx.max_win, hmon, 0x3760100bu) == TRUE);
    CHECK(pDestroyWindow(shell) == TRUE);
    HWND shell2 = pCreateWindowExW(
        0u, kClass, NULL, WS_POPUP | WS_VISIBLE,
        0, 0, 64, 64, NULL, NULL, hinst, NULL);
    CHECK(shell2 != NULL);
    CHECK(pNtUserSetShellWindowEx(shell2, shell2) == TRUE);
    uint64_t iam_key2 = 0u;
    CHECK(pNtUserAcquireIAMKey(&iam_key2) == TRUE);
    CHECK(iam_key2 != 0u);
    CHECK(pNtUserEnableIAMAccess(&iam_key2, TRUE) == TRUE);
    CHECK(run_worker_cmd(&wctx, 1) == 0);
    CHECK(pGetWindowRect(wctx.max_win, &rc) == TRUE && rect_eq(&rc, &max_before_stale));

    // Restore original monitor work area before tearing down shell2.
    CHECK(pNtUserSetMonitorWorkArea(hmon, &orig_work) == 0);
    CHECK(pDestroyWindow(shell2) == TRUE);

    SetLastError(0u);
    CHECK(pUserMigrateByOrd(wctx.max_win, hmon, 0x3760100cu) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(run_worker_cmd(&wctx, 0) == 0);
    CHECK(wait_with_sent(worker, pPeekMessageW));
    DWORD exit_code = 1u;
    CHECK(GetExitCodeThread(worker, &exit_code) == TRUE && exit_code == 0u);
    CloseHandle(worker);
    CloseHandle(wctx.ev_done);
    CloseHandle(wctx.ev_cmd);
    CloseHandle(wctx.ev_ready);
    CloseHandle(g_ev_revoke_done);
    CloseHandle(g_ev_revoke_req);

    CHECK(pDestroyWindow(same_thread) == TRUE);
    pSetThreadDpiAwarenessContext(saved_dpi);
    CHECK(pUnregisterClassW(kClass, hinst) == TRUE);

    puts("PASS zero_migrate376");
    return 0;
}
