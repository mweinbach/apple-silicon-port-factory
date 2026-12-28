// Verified Win64 dynamic guest test for shell window Z-order and asynchronous
// positioning syscalls (win32u/position294.rs) and the Wine-declared user32
// RaiseLowerShellWindow wrapper:
//   - win32u!NtUserRaiseLowerShellWindow
//   - user32!RaiseLowerShellWindow (named + ordinal #2687)
//   - win32u!NtUserShellSetWindowPos
//
// Retail Win64 evidence:
// - Windows 11 10.0.26100.863 win32kfull.sys + win32kfull.pdb:
//   - NtUserRaiseLowerShellWindow (0x2a3120): ValidateHwnd (1400) ->
//     FNID 0x29D/0x29F rejection preserving LastError ->
//     pDeskInfo->ppiShellProcess (5) -> pDeskInfo->spwndShell (87) ->
//     fRaise != 0: clear WFBOTTOMMOST + xxxSetForegroundWindowWithOptions +
//     xxxSetWindowPos(HWND_TOP, 0x13); fRaise == 0: set WFBOTTOMMOST +
//     xxxSetWindowPos(HWND_BOTTOM, 0x13).
//   - NtUserShellSetWindowPos (0x2a7ea0; also 10.0.22000.194 0x2013e0):
//     6-arg (hwnd, hwndInsertAfter, prc, state, options, requestId) ->
//     IAMThreadAccessGranted (5) -> options & ~0x3F (87) -> state <= 3 (87) ->
//     Per-Monitor DPI context (5) -> ValidateHwndIAM + _IsTopLevelWindow +
//     cross-thread target (87) -> insertAfter ZBID (5) & WS_EX_TOPMOST (87) ->
//     hung/ghost (5023) -> option/foreground-lock gates ->
//     optional RECT + state==3 NULL-rect rules -> async target-thread dispatch.
// - Windows 11 10.0.26100.712 / 10.0.28000.1516 user32.dll + Wine 12 user32.spec:
//   - RaiseLowerShellWindow (#2687, 0x740f0 / 0x753a0): direct jmp to win32u.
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
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef ERROR_INVALID_STATE
#define ERROR_INVALID_STATE 5023u
#endif
#ifndef HWND_BOTTOM
#define HWND_BOTTOM ((HWND)(uintptr_t)1u)
#endif
#ifndef HWND_TOPMOST
#define HWND_TOPMOST ((HWND)(intptr_t)-1)
#endif
#ifndef HWND_NOTOPMOST
#define HWND_NOTOPMOST ((HWND)(intptr_t)-2)
#endif
#ifndef HWND_MESSAGE
#define HWND_MESSAGE ((HWND)(intptr_t)-3)
#endif
#ifndef GW_HWNDNEXT
#define GW_HWNDNEXT 2u
#endif
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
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
#ifndef LSFW_LOCK
#define LSFW_LOCK 1u
#endif
#ifndef LSFW_UNLOCK
#define LSFW_UNLOCK 2u
#endif
#ifndef MONITOR_DEFAULTTONEAREST
#define MONITOR_DEFAULTTONEAREST 2u
#endif

#define SSWPS_NORMAL   0u
#define SSWPS_MAXIMIZE 1u
#define SSWPS_MINIMIZE 2u
#define SSWPS_ARRANGED 3u

#define SSWPO_NOACTIVATE       0x01u
#define SSWPO_NOZORDER         0x02u
#define SSWPO_MIGRATE_MONITOR  0x04u
#define SSWPO_SET_RESTORE_RECT 0x08u
#define SSWPO_ACTIVATE         0x10u
#define SSWPO_NO_NOTIFY        0x20u

typedef BOOL    (WINAPI *PFN_NtUserSetShellWindowEx)(HWND, HWND);
typedef BOOL    (WINAPI *PFN_NtUserAcquireIAMKey)(uint64_t *);
typedef BOOL    (WINAPI *PFN_NtUserEnableIAMAccess)(const uint64_t *, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserRegisterGhostWindow)(HWND, HWND);
typedef BOOL    (WINAPI *PFN_RaiseLowerShellWindow)(HWND, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserShellSetWindowPos)(HWND, HWND, const RECT *, ULONG, ULONG, ULONG);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef HWND    (WINAPI *PFN_GetTopWindow)(HWND);
typedef HWND    (WINAPI *PFN_GetWindow)(HWND, UINT);
typedef BOOL    (WINAPI *PFN_GetWindowRect)(HWND, LPRECT);
typedef BOOL    (WINAPI *PFN_GetWindowPlacement)(HWND, WINDOWPLACEMENT *);
typedef BOOL    (WINAPI *PFN_IsIconic)(HWND);
typedef BOOL    (WINAPI *PFN_IsZoomed)(HWND);
typedef BOOL    (WINAPI *PFN_IsWindowArranged)(HWND);
typedef HWND    (WINAPI *PFN_SetActiveWindow)(HWND);
typedef BOOL    (WINAPI *PFN_SetForegroundWindow)(HWND);
typedef HWND    (WINAPI *PFN_GetActiveWindow)(void);
typedef HWND    (WINAPI *PFN_GetForegroundWindow)(void);
typedef BOOL    (WINAPI *PFN_LockSetForegroundWindow)(UINT);
typedef void *  (WINAPI *PFN_SetThreadDpiAwarenessContext)(void *);
typedef HMONITOR (WINAPI *PFN_MonitorFromWindow)(HWND, DWORD);
typedef HMONITOR (WINAPI *PFN_MonitorFromRect)(LPCRECT, DWORD);
typedef BOOL    (WINAPI *PFN_GetMonitorInfoW)(HMONITOR, LPMONITORINFO);

static PFN_DefWindowProcW          g_def_wndproc = NULL;
static PFN_GetTopWindow            g_get_top_window = NULL;
static PFN_GetWindow               g_get_window = NULL;
static PFN_LockSetForegroundWindow g_lock_fg = NULL;

static HWND          g_hijack_hwnd = NULL;
static RECT          g_hijack_rect = { 0, 0, 0, 0 };
static volatile LONG g_hijack_hits = 0;

static HWND          g_lock_cb_hwnd = NULL;
static volatile LONG g_lock_cb_hits = 0;

static LRESULT CALLBACK pos_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_WINDOWPOSCHANGING) {
        if (g_lock_cb_hwnd != NULL && hwnd == g_lock_cb_hwnd && g_lock_fg != NULL) {
            g_lock_cb_hwnd = NULL;
            g_lock_fg(LSFW_LOCK);
            InterlockedIncrement(&g_lock_cb_hits);
        }
        if (g_hijack_hwnd != NULL && hwnd == g_hijack_hwnd) {
            WINDOWPOS *wpos = (WINDOWPOS *)lp;
            if (wpos != NULL && (wpos->flags & (SWP_NOMOVE | SWP_NOSIZE)) == 0u) {
                wpos->x  = g_hijack_rect.left;
                wpos->y  = g_hijack_rect.top;
                wpos->cx = g_hijack_rect.right - g_hijack_rect.left;
                wpos->cy = g_hijack_rect.bottom - g_hijack_rect.top;
                InterlockedIncrement(&g_hijack_hits);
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
    PFN_NtUserRegisterGhostWindow fn_reg_ghost;
    HINSTANCE                     hinst;
    const wchar_t                *cls;
    HANDLE                        ev_ready;
    HANDLE                        ev_pump;
    HANDLE                        ev_pumped;
    volatile LONG                 stop;
    volatile LONG                 destroy_anchor_tmp;
    HWND                          target;
    HWND                          anchor;
    HWND                          anchor_tmp;
    HWND                          topmost;
    HWND                          child;
    HWND                          msg_only;
    HWND                          ghost;
    HWND                          hung_dummy;
    volatile int                  failed;
} TargetWorkerCtx;

static void worker_drain(PFN_PeekMessageW fn_peek) {
    MSG msg;
    // A single PeekMessage runs all pending sends, leaving WM_PAINT alone.
    fn_peek(&msg, NULL, 0u, 0u, PM_NOREMOVE);
}

static DWORD WINAPI target_worker_proc(LPVOID param) {
    TargetWorkerCtx *ctx = (TargetWorkerCtx *)param;
    ctx->failed = 0;

    ctx->target = ctx->fn_create(
        0u, ctx->cls, NULL, WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        40, 40, 240, 180, NULL, NULL, ctx->hinst, NULL);
    ctx->anchor = ctx->fn_create(
        0u, ctx->cls, NULL, WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        80, 80, 240, 180, NULL, NULL, ctx->hinst, NULL);
    ctx->anchor_tmp = ctx->fn_create(
        0u, ctx->cls, NULL, WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        120, 120, 240, 180, NULL, NULL, ctx->hinst, NULL);
    ctx->topmost = ctx->fn_create(
        WS_EX_TOPMOST, ctx->cls, NULL, WS_POPUP | WS_VISIBLE,
        10, 10, 100, 100, NULL, NULL, ctx->hinst, NULL);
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

    if (!ctx->target || !ctx->anchor || !ctx->anchor_tmp || !ctx->topmost || !ctx->child
        || !ctx->msg_only || !ctx->ghost || !ctx->hung_dummy) {
        ctx->failed = 1;
        SetEvent(ctx->ev_ready);
        return 1u;
    }
    if (ctx->fn_reg_ghost(ctx->ghost, ctx->hung_dummy) != TRUE) {
        ctx->failed = 2;
        SetEvent(ctx->ev_ready);
        return 2u;
    }

    worker_drain(ctx->fn_peek);
    SetEvent(ctx->ev_ready);

    for (;;) {
        if (WaitForSingleObject(ctx->ev_pump, 5000u) != WAIT_OBJECT_0) {
            ctx->failed = 3;
            break;
        }
        if (InterlockedExchange(&ctx->destroy_anchor_tmp, 0) != 0 && ctx->anchor_tmp != NULL) {
            ctx->fn_destroy(ctx->anchor_tmp);
            ctx->anchor_tmp = NULL;
        }
        worker_drain(ctx->fn_peek);
        SetEvent(ctx->ev_pumped);
        if (InterlockedCompareExchange(&ctx->stop, 0, 0) != 0) {
            break;
        }
    }

    if (ctx->anchor_tmp != NULL) {
        ctx->fn_destroy(ctx->anchor_tmp);
    }
    ctx->fn_destroy(ctx->ghost);
    ctx->fn_destroy(ctx->hung_dummy);
    ctx->fn_destroy(ctx->msg_only);
    ctx->fn_destroy(ctx->topmost);
    ctx->fn_destroy(ctx->anchor);
    ctx->fn_destroy(ctx->target);
    return (DWORD)ctx->failed;
}

static BOOL wait_with_sent(HANDLE event, PFN_PeekMessageW peek) {
    DWORD start = GetTickCount();
    do {
        DWORD w = WaitForSingleObject(event, 5u);
        if (w != WAIT_TIMEOUT) return w == WAIT_OBJECT_0;
        MSG msg;
        peek(&msg, NULL, 0, 0, PM_NOREMOVE);
    } while (GetTickCount() - start < 5000u);
    return FALSE;
}

static int pump_worker(TargetWorkerCtx *ctx) {
    CHECK(SetEvent(ctx->ev_pump) == TRUE);
    CHECK(wait_with_sent(ctx->ev_pumped, ctx->fn_peek));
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
    BIND(w32u, NtUserRaiseLowerShellWindow, PFN_RaiseLowerShellWindow);
    BIND(w32u, NtUserShellSetWindowPos, PFN_NtUserShellSetWindowPos);

    // Wine 12 user32.spec declares RaiseLowerShellWindow (#2687), not ShellSetWindowPos.
    PFN_RaiseLowerShellWindow pUserRaiseByName =
        (PFN_RaiseLowerShellWindow)(void *)GetProcAddress(u32, "RaiseLowerShellWindow");
    PFN_RaiseLowerShellWindow pUserRaiseByOrd =
        (PFN_RaiseLowerShellWindow)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2687));
    CHECK(pUserRaiseByName != NULL);
    CHECK(pUserRaiseByOrd == pUserRaiseByName);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(u32, GetTopWindow, PFN_GetTopWindow);
    BIND(u32, GetWindow, PFN_GetWindow);
    BIND(u32, GetWindowRect, PFN_GetWindowRect);
    BIND(u32, GetWindowPlacement, PFN_GetWindowPlacement);
    BIND(u32, IsIconic, PFN_IsIconic);
    BIND(u32, IsZoomed, PFN_IsZoomed);
    BIND(u32, IsWindowArranged, PFN_IsWindowArranged);
    BIND(u32, SetActiveWindow, PFN_SetActiveWindow);
    BIND(u32, SetForegroundWindow, PFN_SetForegroundWindow);
    BIND(u32, GetActiveWindow, PFN_GetActiveWindow);
    BIND(u32, GetForegroundWindow, PFN_GetForegroundWindow);
    BIND(u32, LockSetForegroundWindow, PFN_LockSetForegroundWindow);
    BIND(u32, SetThreadDpiAwarenessContext, PFN_SetThreadDpiAwarenessContext);
    BIND(u32, MonitorFromWindow, PFN_MonitorFromWindow);
    BIND(u32, MonitorFromRect, PFN_MonitorFromRect);
    BIND(u32, GetMonitorInfoW, PFN_GetMonitorInfoW);

    g_def_wndproc    = pDefWindowProcW;
    g_get_top_window = pGetTopWindow;
    g_get_window     = pGetWindow;
    g_lock_fg        = pLockSetForegroundWindow;

    HINSTANCE hinst = GetModuleHandleW(NULL);
    const wchar_t *kClass = L"zero_position294_cls";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = pos_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    void *saved_dpi = pSetThreadDpiAwarenessContext((void *)(intptr_t)-4);
    CHECK(saved_dpi != NULL);

    HWND shell = pCreateWindowExW(
        0u, kClass, NULL, WS_POPUP | WS_VISIBLE,
        0, 0, 80, 80, NULL, NULL, hinst, NULL);
    HWND app = pCreateWindowExW(
        0u, kClass, NULL, WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        20, 20, 200, 160, NULL, NULL, hinst, NULL);
    HWND topmost_local = pCreateWindowExW(
        WS_EX_TOPMOST, kClass, NULL, WS_POPUP | WS_VISIBLE,
        40, 40, 80, 80, NULL, NULL, hinst, NULL);
    HWND msg_local = pCreateWindowExW(
        0u, kClass, NULL, WS_POPUP,
        0, 0, 16, 16, HWND_MESSAGE, NULL, hinst, NULL);
    CHECK(shell && app && topmost_local && msg_local);

    // =========================================================================
    // Part 1: NtUserRaiseLowerShellWindow / user32!RaiseLowerShellWindow (#2687)
    // =========================================================================
    SetLastError(0u);
    CHECK(pNtUserRaiseLowerShellWindow(NULL, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0u);
    CHECK(pUserRaiseByOrd((HWND)(uintptr_t)0x12345678u, FALSE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0x29400001u);
    CHECK(pNtUserRaiseLowerShellWindow(pGetDesktopWindow(), TRUE) == FALSE);
    CHECK(GetLastError() == 0x29400001u);

    SetLastError(0x29400002u);
    CHECK(pUserRaiseByName(msg_local, FALSE) == FALSE);
    CHECK(GetLastError() == 0x29400002u);

    // Before shell registration -> ERROR_ACCESS_DENIED.
    SetLastError(0u);
    CHECK(pNtUserRaiseLowerShellWindow(shell, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Pre-IAM NtUserShellSetWindowPos -> ERROR_ACCESS_DENIED even on bad args.
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(NULL, NULL, NULL, 99u, 0xFFu, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Register genuine guest shell window.
    CHECK(pNtUserSetShellWindowEx(shell, shell) == TRUE);
    CHECK(zorder_above(app, shell));

    // Non-shell window rejected with ERROR_INVALID_PARAMETER.
    SetLastError(0u);
    CHECK(pUserRaiseByOrd(app, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    pSetActiveWindow(app);
    CHECK(pGetForegroundWindow() == app);

    RECT shell_before, shell_after;
    CHECK(pGetWindowRect(shell, &shell_before) == TRUE);

    // Raise shell window via user32 ordinal #2687 wrapper: activates foreground,
    // raises above app, stays below WS_EX_TOPMOST, preserves geometry & LastError.
    SetLastError(0x29400003u);
    CHECK(pUserRaiseByOrd(shell, TRUE) == TRUE);
    CHECK(GetLastError() == 0x29400003u);
    CHECK(pGetForegroundWindow() == shell);
    CHECK(pGetActiveWindow() == shell);
    CHECK(zorder_above(shell, app));
    CHECK(zorder_above(topmost_local, shell));
    CHECK(pGetWindowRect(shell, &shell_after) == TRUE);
    CHECK(rect_eq(&shell_before, &shell_after));

    // Lower shell window via win32u syscall: sends to HWND_BOTTOM preserving LastError.
    SetLastError(0x29400004u);
    CHECK(pNtUserRaiseLowerShellWindow(shell, FALSE) == TRUE);
    CHECK(GetLastError() == 0x29400004u);
    CHECK(zorder_above(app, shell));
    CHECK(pGetWindowRect(shell, &shell_after) == TRUE);
    CHECK(rect_eq(&shell_before, &shell_after));

    // Raising shell while foreground is locked MUST NOT globally unlock foreground.
    pSetActiveWindow(app);
    CHECK(pGetForegroundWindow() == app);
    CHECK(pLockSetForegroundWindow(LSFW_LOCK) == TRUE);
    SetLastError(0x29400005u);
    CHECK(pUserRaiseByOrd(shell, TRUE) == TRUE);
    CHECK(GetLastError() == 0x29400005u);
    CHECK(pGetForegroundWindow() == shell);
    SetLastError(0u);
    CHECK(pSetForegroundWindow(app) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pLockSetForegroundWindow(LSFW_UNLOCK) == TRUE);
    CHECK(pNtUserRaiseLowerShellWindow(shell, FALSE) == TRUE);

    // =========================================================================
    // Part 2: win32u!NtUserShellSetWindowPos
    // =========================================================================
    TargetWorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.fn_create    = pCreateWindowExW;
    wctx.fn_destroy   = pDestroyWindow;
    wctx.fn_peek      = pPeekMessageW;
    wctx.fn_reg_ghost = pNtUserRegisterGhostWindow;
    wctx.hinst        = hinst;
    wctx.cls          = kClass;
    wctx.ev_ready     = CreateEventW(NULL, FALSE, FALSE, NULL);
    wctx.ev_pump      = CreateEventW(NULL, FALSE, FALSE, NULL);
    wctx.ev_pumped    = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(wctx.ev_ready && wctx.ev_pump && wctx.ev_pumped);

    HANDLE worker = CreateThread(NULL, 0u, target_worker_proc, &wctx, 0u, NULL);
    CHECK(worker != NULL);
    CHECK(wait_with_sent(wctx.ev_ready, pPeekMessageW));
    CHECK(wctx.failed == 0);

    // Still pre-IAM -> ERROR_ACCESS_DENIED.
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, SSWPS_NORMAL, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Acquire IAM key and enable IAM access on this shell thread.
    uint64_t iam_key = 0u;
    CHECK(pNtUserAcquireIAMKey(&iam_key) == TRUE);
    CHECK(iam_key != 0u);
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);

    // Invalid options & state -> ERROR_INVALID_PARAMETER.
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, SSWPS_NORMAL, 0x40u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, 4u, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Non-Per-Monitor DPI awareness -> ERROR_ACCESS_DENIED.
    void *prev_dpi = pSetThreadDpiAwarenessContext((void *)(intptr_t)-1);
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, SSWPS_NORMAL, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    pSetThreadDpiAwarenessContext((void *)(intptr_t)-2);
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, SSWPS_NORMAL, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    pSetThreadDpiAwarenessContext(prev_dpi);

    // Invalid targets (NULL, bogus, desktop, child, message-only, same-thread).
    HWND bad_targets[] = {
        NULL,
        (HWND)(uintptr_t)0x12345678u,
        pGetDesktopWindow(),
        wctx.child,
        wctx.msg_only,
        app
    };
    for (size_t i = 0; i < sizeof(bad_targets) / sizeof(bad_targets[0]); ++i) {
        SetLastError(0u);
        CHECK(pNtUserShellSetWindowPos(bad_targets[i], NULL, NULL, SSWPS_NORMAL, 0u, 0u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    // Invalid insert_after (pseudo-handles, desktop, self, child, msg-only, topmost mismatch).
    HWND bad_after[] = {
        HWND_BOTTOM,
        HWND_TOPMOST,
        HWND_NOTOPMOST,
        pGetDesktopWindow(),
        wctx.target,
        wctx.child,
        wctx.msg_only,
        wctx.topmost
    };
    for (size_t i = 0; i < sizeof(bad_after) / sizeof(bad_after[0]); ++i) {
        SetLastError(0u);
        CHECK(pNtUserShellSetWindowPos(wctx.target, bad_after[i], NULL, SSWPS_NORMAL, 0u, 0u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    // Ghost target -> ERROR_INVALID_STATE.
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.ghost, NULL, NULL, SSWPS_NORMAL, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    // SSWPO_ACTIVATE with insert_after -> ERROR_INVALID_PARAMETER (retail 22000 0x201a82).
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, wctx.anchor, NULL, SSWPS_NORMAL, SSWPO_ACTIVATE, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Foreground lock rejects SSWPO_ACTIVATE with ERROR_INVALID_STATE (even when
    // SSWPO_NOACTIVATE is also set, since PositionWindowAsync clears 0x03), while
    // rect validation runs before PositionWindowAsync and returns ERROR_INVALID_PARAMETER.
    pSetActiveWindow(app);
    CHECK(pGetForegroundWindow() == app);
    CHECK(pLockSetForegroundWindow(LSFW_LOCK) == TRUE);
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, SSWPS_NORMAL, SSWPO_ACTIVATE, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, SSWPS_NORMAL, SSWPO_ACTIVATE | SSWPO_NOACTIVATE, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, (const RECT *)(uintptr_t)0x10u, SSWPS_NORMAL, SSWPO_ACTIVATE, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pLockSetForegroundWindow(LSFW_UNLOCK) == TRUE);

    // Bad rect pointer, PAGE_NOACCESS / straddling rect (read_guest_io_bytes),
    // overflowing/empty rects, NULL rect with 0x04/0x08, NULL rect with SSWPS_ARRANGED.
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, (const RECT *)(uintptr_t)0x10u, SSWPS_NORMAL, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    unsigned char *va_pages = (unsigned char *)VirtualAlloc(
        NULL, 0x8000u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(va_pages != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(va_pages + 0x4000u, 0x4000u, PAGE_NOACCESS, &old_prot) == TRUE);
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(
        wctx.target, NULL, (const RECT *)(const void *)(va_pages + 0x4000u), SSWPS_NORMAL, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(
        wctx.target, NULL, (const RECT *)(const void *)(va_pages + 0x3FF8u), SSWPS_NORMAL, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(VirtualFree(va_pages, 0u, MEM_RELEASE) == TRUE);

    RECT overflow_rc = { INT32_MIN, 0, 100, 100 };
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, &overflow_rc, SSWPS_NORMAL, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    RECT empty_rc = { 100, 100, 100, 200 };
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, &empty_rc, SSWPS_NORMAL, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, SSWPS_NORMAL, SSWPO_MIGRATE_MONITOR, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, SSWPS_NORMAL, SSWPO_SET_RESTORE_RECT, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, SSWPS_ARRANGED, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, SSWPS_ARRANGED, SSWPO_ACTIVATE, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Query primary work area so geometry assertions hold on any host monitor.
    HMONITOR hmon = pMonitorFromWindow(wctx.target, MONITOR_DEFAULTTONEAREST);
    CHECK(hmon != NULL);
    MONITORINFO mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = sizeof(mi);
    CHECK(pGetMonitorInfoW(hmon, &mi) == TRUE);
    RECT work = mi.rcWork;

    // Unimplemented options fail honestly with ERROR_NOT_SUPPORTED.
    RECT valid_rc = { work.left + 80, work.top + 80, work.left + 320, work.top + 260 };
    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, SSWPS_NORMAL, SSWPO_NO_NOTIFY, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, &valid_rc, SSWPS_ARRANGED, SSWPO_SET_RESTORE_RECT, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, &valid_rc, SSWPS_NORMAL, SSWPO_MIGRATE_MONITOR, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    // 1. Async SSWPS_NORMAL with unaligned RECT + insert_after + SSWPO_NOACTIVATE.
    pSetActiveWindow(app);
    RECT moved_rc = { work.left + 110, work.top + 95, work.left + 430, work.top + 355 };
    unsigned char unaligned_buf[20];
    memset(unaligned_buf, 0, sizeof(unaligned_buf));
    memcpy(unaligned_buf + 1, &moved_rc, sizeof(moved_rc));

    SetLastError(0x29401001u);
    CHECK(pNtUserShellSetWindowPos(
        wctx.target,
        wctx.anchor,
        (const RECT *)(const void *)(unaligned_buf + 1),
        SSWPS_NORMAL,
        SSWPO_NOACTIVATE,
        7u) == TRUE);
    CHECK(GetLastError() == 0x29401001u);
    CHECK(pump_worker(&wctx) == 0);

    RECT got_rc;
    CHECK(pGetWindowRect(wctx.target, &got_rc) == TRUE);
    CHECK(rect_eq(&got_rc, &moved_rc));
    CHECK(pGetWindow(wctx.anchor, GW_HWNDNEXT) == wctx.target);
    CHECK(pGetForegroundWindow() == app);
    CHECK(pIsWindowArranged(wctx.target) == FALSE);

    // 2. Async SSWPS_NORMAL with SSWPO_ACTIVATE | SSWPO_NOACTIVATE | SSWPO_NOZORDER
    //    and NULL rect: retail PositionWindowAsync clears 0x03 and activates foreground
    //    without altering Z-order of an already-normal window.
    CHECK(pNtUserShellSetWindowPos(
        wctx.target, NULL, NULL, SSWPS_NORMAL,
        SSWPO_ACTIVATE | SSWPO_NOACTIVATE | SSWPO_NOZORDER, 71u) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(pGetForegroundWindow() == wctx.target);
    CHECK(pGetWindow(wctx.anchor, GW_HWNDNEXT) == wctx.target);

    // 2b. Async SSWPS_MAXIMIZE | SSWPO_NOACTIVATE | SSWPO_NOZORDER maximizes
    //     without activating or altering Z-order.
    pSetActiveWindow(app);
    CHECK(pGetForegroundWindow() == app);
    CHECK(pNtUserShellSetWindowPos(
        wctx.target, NULL, NULL, SSWPS_MAXIMIZE,
        SSWPO_NOACTIVATE | SSWPO_NOZORDER, 72u) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(pIsZoomed(wctx.target) == TRUE);
    CHECK(pGetForegroundWindow() == app);
    CHECK(pGetWindow(wctx.anchor, GW_HWNDNEXT) == wctx.target);

    // 3. Async SSWPS_MAXIMIZE with SSWPO_SET_RESTORE_RECT | SSWPO_MIGRATE_MONITOR.
    RECT restore_rc = { work.left + 60, work.top + 70, work.left + 360, work.top + 290 };
    CHECK(pNtUserShellSetWindowPos(
        wctx.target,
        NULL,
        &restore_rc,
        SSWPS_MAXIMIZE,
        SSWPO_SET_RESTORE_RECT | SSWPO_MIGRATE_MONITOR,
        8u) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(pIsZoomed(wctx.target) == TRUE);

    WINDOWPLACEMENT wp;
    memset(&wp, 0, sizeof(wp));
    wp.length = sizeof(wp);
    CHECK(pGetWindowPlacement(wctx.target, &wp) == TRUE);
    RECT expected_wp_normal = {
        restore_rc.left - work.left,
        restore_rc.top - work.top,
        restore_rc.right - work.left,
        restore_rc.bottom - work.top
    };
    CHECK(rect_eq(&wp.rcNormalPosition, &expected_wp_normal));

    // 4. Async SSWPS_MINIMIZE with SSWPO_NOACTIVATE | SSWPO_MIGRATE_MONITOR.
    CHECK(pNtUserShellSetWindowPos(
        wctx.target,
        NULL,
        &restore_rc,
        SSWPS_MINIMIZE,
        SSWPO_NOACTIVATE | SSWPO_MIGRATE_MONITOR,
        9u) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(pIsIconic(wctx.target) == TRUE);
    CHECK(pMonitorFromWindow(wctx.target, MONITOR_DEFAULTTONEAREST)
        == pMonitorFromRect(&restore_rc, MONITOR_DEFAULTTONEAREST));

    // 5. Async SSWPS_ARRANGED with NULL rect + SSWPO_ACTIVATE on minimized window:
    //    remaps state 3 -> 0 (restore to normal) and activates foreground.
    CHECK(pNtUserShellSetWindowPos(
        wctx.target, NULL, NULL, SSWPS_ARRANGED, SSWPO_ACTIVATE, 10u) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(pIsIconic(wctx.target) == FALSE);
    CHECK(pIsZoomed(wctx.target) == FALSE);
    CHECK(pIsWindowArranged(wctx.target) == FALSE);
    CHECK(pGetWindowRect(wctx.target, &got_rc) == TRUE);
    CHECK(rect_eq(&got_rc, &restore_rc));
    CHECK(pGetForegroundWindow() == wctx.target);

    // 6. Async SSWPS_ARRANGED with work-area left-half snap rect -> real IsWindowArranged == TRUE,
    //    allows NULL-rect Z-order under SSWPS_ARRANGED, then SSWPS_NORMAL restores & clears arranged.
    RECT snap_rc = {
        work.left,
        work.top,
        work.left + (work.right - work.left) / 2,
        work.bottom
    };
    CHECK(pNtUserShellSetWindowPos(
        wctx.target, NULL, &snap_rc, SSWPS_ARRANGED, SSWPO_NOACTIVATE, 11u) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(pGetWindowRect(wctx.target, &got_rc) == TRUE);
    CHECK(rect_eq(&got_rc, &snap_rc));
    CHECK(pIsWindowArranged(wctx.target) == TRUE);
    CHECK(pGetWindowPlacement(wctx.target, &wp) == TRUE);
    CHECK(rect_eq(&wp.rcNormalPosition, &expected_wp_normal));

    CHECK(pNtUserShellSetWindowPos(
        wctx.target, wctx.anchor, NULL, SSWPS_ARRANGED, 0u, 12u) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(pGetWindow(wctx.anchor, GW_HWNDNEXT) == wctx.target);
    CHECK(pGetWindowRect(wctx.target, &got_rc) == TRUE);
    CHECK(rect_eq(&got_rc, &snap_rc));
    CHECK(pIsWindowArranged(wctx.target) == TRUE);

    CHECK(pNtUserShellSetWindowPos(
        wctx.target, NULL, NULL, SSWPS_NORMAL, SSWPO_NOACTIVATE, 13u) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(pGetWindowRect(wctx.target, &got_rc) == TRUE);
    CHECK(rect_eq(&got_rc, &restore_rc));
    CHECK(pIsWindowArranged(wctx.target) == FALSE);

    // 7. Callback geometry hijack during SSWPS_ARRANGED prevents falsely marking IsWindowArranged.
    g_hijack_rect.left   = work.left + 140;
    g_hijack_rect.top    = work.top + 130;
    g_hijack_rect.right  = work.left + 330;
    g_hijack_rect.bottom = work.top + 270;
    InterlockedExchange(&g_hijack_hits, 0);
    g_hijack_hwnd = wctx.target;
    CHECK(pNtUserShellSetWindowPos(
        wctx.target, NULL, &snap_rc, SSWPS_ARRANGED, SSWPO_NOACTIVATE, 14u) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    g_hijack_hwnd = NULL;
    CHECK(InterlockedCompareExchange(&g_hijack_hits, 0, 0) >= 1);
    CHECK(pGetWindowRect(wctx.target, &got_rc) == TRUE);
    CHECK(rect_eq(&got_rc, &g_hijack_rect));
    CHECK(pIsWindowArranged(wctx.target) == FALSE);

    // 8. Queued anchor destroyed before delivery: geometry still applies, Z-order stays below anchor.
    CHECK(zorder_above(wctx.anchor, wctx.target));
    RECT moved_rc2 = { work.left + 75, work.top + 85, work.left + 315, work.top + 255 };
    CHECK(pNtUserShellSetWindowPos(
        wctx.target, wctx.anchor_tmp, &moved_rc2, SSWPS_NORMAL, SSWPO_NOACTIVATE, 15u) == TRUE);
    InterlockedExchange(&wctx.destroy_anchor_tmp, 1);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(pGetWindowRect(wctx.target, &got_rc) == TRUE);
    CHECK(rect_eq(&got_rc, &moved_rc2));
    CHECK(zorder_above(wctx.anchor, wctx.target));

    // 8b. Queued SSWPO_ACTIVATE with non-null rect never auto-activates bypassing
    //     LockSetForegroundWindow engaged after queuing and before delivery.
    pSetActiveWindow(app);
    CHECK(pGetForegroundWindow() == app);
    RECT locked_rc = { work.left + 95, work.top + 90, work.left + 335, work.top + 260 };
    CHECK(pNtUserShellSetWindowPos(
        wctx.target, NULL, &locked_rc, SSWPS_NORMAL, SSWPO_ACTIVATE, 16u) == TRUE);
    CHECK(pLockSetForegroundWindow(LSFW_LOCK) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(pGetWindowRect(wctx.target, &got_rc) == TRUE);
    CHECK(rect_eq(&got_rc, &locked_rc));
    CHECK(pGetForegroundWindow() == app);
    CHECK(pLockSetForegroundWindow(LSFW_UNLOCK) == TRUE);

    // 8c. Callback-time LockSetForegroundWindow during WM_WINDOWPOSCHANGING
    //     blocks activation right before SetForegroundWindow.
    pSetActiveWindow(app);
    CHECK(pGetForegroundWindow() == app);
    RECT cb_lock_rc = { work.left + 115, work.top + 105, work.left + 355, work.top + 275 };
    InterlockedExchange(&g_lock_cb_hits, 0);
    g_lock_cb_hwnd = wctx.target;
    CHECK(pNtUserShellSetWindowPos(
        wctx.target, NULL, &cb_lock_rc, SSWPS_NORMAL, SSWPO_ACTIVATE, 17u) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    g_lock_cb_hwnd = NULL;
    CHECK(InterlockedCompareExchange(&g_lock_cb_hits, 0, 0) == 1);
    CHECK(pGetWindowRect(wctx.target, &got_rc) == TRUE);
    CHECK(rect_eq(&got_rc, &cb_lock_rc));
    CHECK(pGetForegroundWindow() == app);
    CHECK(pLockSetForegroundWindow(LSFW_UNLOCK) == TRUE);

    // 8d. Queued request dropped at delivery when caller revokes IAM before pump.
    RECT revoked_rc = { work.left + 150, work.top + 140, work.left + 390, work.top + 310 };
    CHECK(pNtUserShellSetWindowPos(
        wctx.target, NULL, &revoked_rc, SSWPS_NORMAL, SSWPO_ACTIVATE, 18u) == TRUE);
    CHECK(pNtUserEnableIAMAccess(&iam_key, FALSE) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(pGetWindowRect(wctx.target, &got_rc) == TRUE);
    CHECK(rect_eq(&got_rc, &cb_lock_rc));
    CHECK(pGetForegroundWindow() == app);
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);

    // 9. Replacing shell window with a new shell + new IAM grant on the same caller
    //    drops a queued request from the old shell identity; destroying shell2
    //    tears down shell registration & IAM -> ERROR_ACCESS_DENIED.
    RECT stale_shell_rc = { work.left + 165, work.top + 155, work.left + 405, work.top + 325 };
    CHECK(pNtUserShellSetWindowPos(
        wctx.target, NULL, &stale_shell_rc, SSWPS_NORMAL, SSWPO_NOACTIVATE, 19u) == TRUE);
    CHECK(pDestroyWindow(shell) == TRUE);
    HWND shell2 = pCreateWindowExW(
        0u, kClass, NULL, WS_POPUP | WS_VISIBLE,
        0, 0, 80, 80, NULL, NULL, hinst, NULL);
    CHECK(shell2 != NULL);
    CHECK(pNtUserSetShellWindowEx(shell2, shell2) == TRUE);
    uint64_t iam_key2 = 0u;
    CHECK(pNtUserAcquireIAMKey(&iam_key2) == TRUE);
    CHECK(iam_key2 != 0u);
    CHECK(pNtUserEnableIAMAccess(&iam_key2, TRUE) == TRUE);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(pGetWindowRect(wctx.target, &got_rc) == TRUE);
    CHECK(rect_eq(&got_rc, &cb_lock_rc));

    CHECK(pDestroyWindow(shell2) == TRUE);

    SetLastError(0u);
    CHECK(pUserRaiseByName(app, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0u);
    CHECK(pNtUserShellSetWindowPos(wctx.target, NULL, NULL, SSWPS_NORMAL, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    InterlockedExchange(&wctx.stop, 1);
    CHECK(pump_worker(&wctx) == 0);
    CHECK(wait_with_sent(worker, pPeekMessageW));
    DWORD exit_code = 1u;
    CHECK(GetExitCodeThread(worker, &exit_code) == TRUE && exit_code == 0u);
    CloseHandle(worker);
    CloseHandle(wctx.ev_pumped);
    CloseHandle(wctx.ev_pump);
    CloseHandle(wctx.ev_ready);

    CHECK(pDestroyWindow(msg_local) == TRUE);
    CHECK(pDestroyWindow(topmost_local) == TRUE);
    CHECK(pDestroyWindow(app) == TRUE);
    pSetThreadDpiAwarenessContext(saved_dpi);
    CHECK(pUnregisterClassW(kClass, hinst) == TRUE);

    puts("PASS zero_position294");
    return 0;
}
