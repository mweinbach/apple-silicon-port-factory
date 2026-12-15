// Verified Win64 dynamic guest test for win32u!NtUserSetWindowShowState,
// win32u!NtUserSetWindowArrangement, and matching -noname USER32 ordinals
// #2579 (SetWindowShowState) and #2566 (SetWindowArrangement) in
// win32u/arrange294.rs.
//
// Retail Win64/x86 PE/PDB corroboration:
// - Windows 10 10.0.19041.329 win32kfull.sys + win32kfull.pdb (x64 & x86):
//   - _NtUserSetWindowShowState@16 (x86 0x15a426), NtUserSetWindowShowState
//     (x64 0x203560), table 0x2f5098 [16,15,18,17,20,19], xxxSetWindowShowState
//     (0x2427bc), xxxShowWindowEx (0xcf4c8, cold 0x1a3f98), SEH -> ERROR_NOACCESS.
//   - _NtUserSetWindowArrangement@16 (x86 0x159f79), NtUserSetWindowArrangement
//     (x64 0x202ed0), BeginSetWindowArrangement (0x20aaa0),
//     xxxEndSetWindowArrangement (0x20e120), ArrangementStyleFromOverlap
//     (0x20aa4c), ArrangeActionCompatibleWithStyle (0x20a964),
//     xxxArrangeWindow (0x20d81c, flags & 4 vertical semi-maximize toggle).
// - Windows 11 10.0.22000.194 & 10.0.26100 win32kfull.sys:
//   - NtUserSetWindowShowState (22000 0x200c10, 26100 0x2bc660) identical.
// - Retail user32.dll + user32.pdb (10.0.10240.18394, 10.0.26100.712,
//   10.0.28000.1516):
//   - #2566 (-noname SetWindowArrangement) & #2579 (-noname SetWindowShowState):
//     zero ordinal reuse across TH1..28000; both remain -noname in user32.dll.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_INVALID_FLAGS
#define ERROR_INVALID_FLAGS 1004u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef ERROR_INVALID_SHOWWIN_COMMAND
#define ERROR_INVALID_SHOWWIN_COMMAND 1449u
#endif
#ifndef ERROR_INVALID_STATE
#define ERROR_INVALID_STATE 5023u
#endif
#ifndef HWND_TOP
#define HWND_TOP ((HWND)0)
#endif
#ifndef HWND_MESSAGE
#define HWND_MESSAGE ((HWND)(intptr_t)-3)
#endif
#ifndef GW_HWNDNEXT
#define GW_HWNDNEXT 2u
#endif
#ifndef MONITOR_DEFAULTTONEAREST
#define MONITOR_DEFAULTTONEAREST 2u
#endif
#ifndef SW_MINIMIZE
#define SW_MINIMIZE 6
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
#ifndef WS_CHILD
#define WS_CHILD 0x40000000u
#endif
#ifndef WM_WINDOWPOSCHANGING
#define WM_WINDOWPOSCHANGING 0x0046u
#endif
#ifndef WM_WINDOWPOSCHANGED
#define WM_WINDOWPOSCHANGED 0x0047u
#endif
#ifndef PM_NOREMOVE
#define PM_NOREMOVE 0x0000u
#endif
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
#endif
#ifndef QS_SENDMESSAGE
#define QS_SENDMESSAGE 0x0040u
#endif

#define SWA_NOACTIVATE      0x1u
#define SWA_UNSUPPORTED_BIT 0x2u
#define SWA_TOGGLE_VERTICAL 0x4u

typedef BOOL    (WINAPI *PFN_NtUserSetShellWindowEx)(HWND, HWND);
typedef BOOL    (WINAPI *PFN_AcquireIAMKey)(uint64_t *);
typedef BOOL    (WINAPI *PFN_EnableIAMAccess)(uint64_t, BOOL);
typedef BOOL    (WINAPI *PFN_RegisterWindowArrangementCallout)(HWND, BOOL);
typedef BOOL    (WINAPI *PFN_EnableShellWindowManagementBehavior)(ULONG, ULONG);
typedef BOOL    (WINAPI *PFN_SetWindowShowState)(HWND, ULONG, ULONG, const RECT *);
typedef BOOL    (WINAPI *PFN_SetWindowArrangement)(HWND, const RECT *, const RECT *, ULONG);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef BOOL    (WINAPI *PFN_ShowWindow)(HWND, int);
typedef BOOL    (WINAPI *PFN_SetWindowPos)(HWND, HWND, int, int, int, int, UINT);
typedef BOOL    (WINAPI *PFN_GetWindowRect)(HWND, LPRECT);
typedef BOOL    (WINAPI *PFN_GetWindowPlacement)(HWND, WINDOWPLACEMENT *);
typedef BOOL    (WINAPI *PFN_IsWindow)(HWND);
typedef BOOL    (WINAPI *PFN_IsWindowArranged)(HWND);
typedef BOOL    (WINAPI *PFN_IsZoomed)(HWND);
typedef BOOL    (WINAPI *PFN_IsIconic)(HWND);
typedef HWND    (WINAPI *PFN_SetActiveWindow)(HWND);
typedef HWND    (WINAPI *PFN_GetForegroundWindow)(void);
typedef HWND    (WINAPI *PFN_GetWindow)(HWND, UINT);
typedef HMONITOR (WINAPI *PFN_MonitorFromWindow)(HWND, DWORD);
typedef BOOL    (WINAPI *PFN_GetMonitorInfoW)(HMONITOR, LPMONITORINFO);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef BOOL    (WINAPI *PFN_TranslateMessage)(const MSG *);
typedef LRESULT (WINAPI *PFN_DispatchMessageW)(const MSG *);
typedef DWORD   (WINAPI *PFN_MsgWaitForMultipleObjects)(DWORD, const HANDLE *, BOOL, DWORD, DWORD);
typedef void *  (WINAPI *PFN_SetThreadDpiAwarenessContext)(void *);

static PFN_DefWindowProcW g_def_wndproc = NULL;
static PFN_DestroyWindow  g_destroy_win = NULL;
static volatile int       g_cb_mode     = 0;

static LRESULT CALLBACK callback_race_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_WINDOWPOSCHANGING && g_cb_mode == 1 && lp != 0) {
        WINDOWPOS *wpos = (WINDOWPOS *)(uintptr_t)lp;
        wpos->cx = 120;
        wpos->cy = 120;
        return 0;
    }
    if (msg == WM_WINDOWPOSCHANGING && g_cb_mode == 3 && lp != 0) {
        WINDOWPOS *wpos = (WINDOWPOS *)(uintptr_t)lp;
        wpos->flags |= SWP_NOMOVE | SWP_NOSIZE;
        return 0;
    }
    if (msg == WM_WINDOWPOSCHANGED && g_cb_mode == 2) {
        g_cb_mode = 0;
        if (g_destroy_win) {
            g_destroy_win(hwnd);
        }
        return 0;
    }
    return g_def_wndproc ? g_def_wndproc(hwnd, msg, wp, lp) : 0;
}

typedef struct {
    PFN_CreateWindowExW           fn_create;
    PFN_DestroyWindow             fn_destroy;
    PFN_IsWindow                  fn_is_window;
    PFN_PeekMessageW              fn_peek;
    PFN_TranslateMessage          fn_translate;
    PFN_DispatchMessageW          fn_dispatch;
    PFN_MsgWaitForMultipleObjects fn_msg_wait;
    HINSTANCE                     hinst;
    const wchar_t                *cls;
    const wchar_t                *cb_cls;
    HANDLE                        ev_ready;
    HANDLE                        ev_pump;
    HANDLE                        ev_pumped;
    HANDLE                        ev_hold;
    HANDLE                        ev_held;
    HANDLE                        ev_release;
    HANDLE                        ev_quit;
    HWND                          target;
    HWND                          child;
    HWND                          fixed;
    HWND                          msg_win;
    HWND                          cb_win;
    volatile DWORD                last_err;
    volatile int                  failed;
} WorkerCtx;

static void drain_queue(
    PFN_PeekMessageW fn_peek,
    PFN_TranslateMessage fn_translate,
    PFN_DispatchMessageW fn_dispatch,
    DWORD *err_out
) {
    MSG msg;
    DWORD saved = 0;
    SetLastError(0);
    while (fn_peek(&msg, NULL, 0, 0, PM_REMOVE)) {
        DWORD e = GetLastError();
        if (e != 0) saved = e;
        fn_translate(&msg);
        fn_dispatch(&msg);
        SetLastError(0);
    }
    DWORD e = GetLastError();
    if (e != 0) saved = e;
    if (err_out && saved != 0) {
        *err_out = saved;
    }
}

static DWORD WINAPI target_worker_proc(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    ctx->failed = 0;

    // Ensure queue exists before creating windows.
    MSG dummy;
    ctx->fn_peek(&dummy, NULL, 0, 0, PM_NOREMOVE);

    ctx->target = ctx->fn_create(
        0, ctx->cls, L"arrange_target", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        50, 50, 300, 220, NULL, NULL, ctx->hinst, NULL);
    ctx->child = ctx->fn_create(
        0, ctx->cls, L"arrange_child", WS_CHILD | WS_VISIBLE,
        10, 10, 80, 40, ctx->target, NULL, ctx->hinst, NULL);
    ctx->fixed = ctx->fn_create(
        0, ctx->cls, L"arrange_fixed", WS_POPUP | WS_VISIBLE,
        80, 80, 200, 150, NULL, NULL, ctx->hinst, NULL);
    ctx->msg_win = ctx->fn_create(
        0, ctx->cls, L"arrange_msg", 0,
        0, 0, 0, 0, HWND_MESSAGE, NULL, ctx->hinst, NULL);
    ctx->cb_win = ctx->fn_create(
        0, ctx->cb_cls, L"arrange_cb", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        90, 90, 260, 190, NULL, NULL, ctx->hinst, NULL);

    if (!ctx->target || !ctx->child || !ctx->fixed || !ctx->msg_win || !ctx->cb_win) {
        ctx->failed = 1;
        SetEvent(ctx->ev_ready);
        return 1;
    }
    SetEvent(ctx->ev_ready);

    HANDLE handles[3] = { ctx->ev_quit, ctx->ev_pump, ctx->ev_hold };
    DWORD pending_err = 0;
    for (;;) {
        DWORD w = ctx->fn_msg_wait(3u, handles, FALSE, 25u, QS_SENDMESSAGE);
        if (w == WAIT_OBJECT_0 + 2u) {
            ResetEvent(ctx->ev_hold);
            SetEvent(ctx->ev_held);
            WaitForSingleObject(ctx->ev_release, 5000u);
            ResetEvent(ctx->ev_release);
            continue;
        }
        drain_queue(ctx->fn_peek, ctx->fn_translate, ctx->fn_dispatch, &pending_err);
        if (w == WAIT_OBJECT_0) {
            break;
        }
        if (w == WAIT_OBJECT_0 + 1u) {
            ResetEvent(ctx->ev_pump);
            drain_queue(ctx->fn_peek, ctx->fn_translate, ctx->fn_dispatch, &pending_err);
            ctx->last_err = pending_err;
            pending_err = 0;
            SetEvent(ctx->ev_pumped);
        }
    }

    if (ctx->cb_win && ctx->fn_is_window(ctx->cb_win)) {
        ctx->fn_destroy(ctx->cb_win);
    }
    ctx->fn_destroy(ctx->msg_win);
    ctx->fn_destroy(ctx->fixed);
    ctx->fn_destroy(ctx->child);
    ctx->fn_destroy(ctx->target);
    return 0;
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

static BOOL pump_worker(
    WorkerCtx *ctx,
    PFN_PeekMessageW fn_peek,
    PFN_TranslateMessage fn_translate,
    PFN_DispatchMessageW fn_dispatch,
    PFN_MsgWaitForMultipleObjects fn_msg_wait,
    DWORD *out_err
) {
    ResetEvent(ctx->ev_pumped);
    SetEvent(ctx->ev_pump);
    for (int i = 0; i < 400; ++i) {
        DWORD w = fn_msg_wait(1u, &ctx->ev_pumped, FALSE, 25u, QS_SENDMESSAGE);
        drain_queue(fn_peek, fn_translate, fn_dispatch, NULL);
        if (w == WAIT_OBJECT_0) {
            if (out_err) *out_err = ctx->last_err;
            return TRUE;
        }
    }
    return FALSE;
}

static BOOL rect_eq(const RECT *a, const RECT *b) {
    return a->left == b->left && a->top == b->top && a->right == b->right && a->bottom == b->bottom;
}

static BOOL is_above(PFN_GetWindow fn_get_win, HWND upper, HWND lower) {
    HWND cur = fn_get_win(upper, GW_HWNDNEXT);
    for (int i = 0; cur != NULL && i < 256; ++i) {
        if (cur == lower) return TRUE;
        cur = fn_get_win(cur, GW_HWNDNEXT);
    }
    return FALSE;
}

static BOOL get_normal_screen_rect(
    PFN_GetWindowPlacement fn_get_wp,
    HWND hwnd,
    const RECT *work,
    RECT *out
) {
    WINDOWPLACEMENT wp;
    memset(&wp, 0, sizeof(wp));
    wp.length = sizeof(wp);
    if (!fn_get_wp(hwnd, &wp)) return FALSE;
    out->left   = wp.rcNormalPosition.left   + work->left;
    out->top    = wp.rcNormalPosition.top    + work->top;
    out->right  = wp.rcNormalPosition.right  + work->left;
    out->bottom = wp.rcNormalPosition.bottom + work->top;
    return TRUE;
}

int main(void) {
    HMODULE k32  = GetModuleHandleA("kernel32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(k32 && w32u && u32);
    CHECK(is_port_builtin(k32) && is_port_builtin(w32u) && is_port_builtin(u32));

    // Resolve win32u syscalls by name and matching -noname USER32 ordinals strictly by ordinal.
    BIND(w32u, NtUserSetShellWindowEx, PFN_NtUserSetShellWindowEx);
    BIND(w32u, NtUserEnableShellWindowManagementBehavior, PFN_EnableShellWindowManagementBehavior);
    BIND(w32u, NtUserSetWindowShowState, PFN_SetWindowShowState);
    BIND(w32u, NtUserSetWindowArrangement, PFN_SetWindowArrangement);

    BIND_ORD(u32, 2509, pAcquireIAMKey, PFN_AcquireIAMKey);
    BIND_ORD(u32, 2510, pEnableIAMAccess, PFN_EnableIAMAccess);
    BIND_ORD(u32, 2564, pRegisterWindowArrangementCallout, PFN_RegisterWindowArrangementCallout);
    BIND_ORD(u32, 2566, pOrdSetWindowArrangement, PFN_SetWindowArrangement);
    BIND_ORD(u32, 2579, pOrdSetWindowShowState, PFN_SetWindowShowState);

    // Confirm -noname hygiene on USER32.
    CHECK(GetProcAddress(u32, "SetWindowArrangement") == NULL);
    CHECK(GetProcAddress(u32, "SetWindowShowState") == NULL);
    CHECK(GetProcAddress(u32, "NtUserSetWindowArrangement") == NULL);
    CHECK(GetProcAddress(u32, "NtUserSetWindowShowState") == NULL);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(u32, ShowWindow, PFN_ShowWindow);
    BIND(u32, SetWindowPos, PFN_SetWindowPos);
    BIND(u32, GetWindowRect, PFN_GetWindowRect);
    BIND(u32, GetWindowPlacement, PFN_GetWindowPlacement);
    BIND(u32, IsWindow, PFN_IsWindow);
    BIND(u32, IsWindowArranged, PFN_IsWindowArranged);
    BIND(u32, IsZoomed, PFN_IsZoomed);
    BIND(u32, IsIconic, PFN_IsIconic);
    BIND(u32, SetActiveWindow, PFN_SetActiveWindow);
    BIND(u32, GetForegroundWindow, PFN_GetForegroundWindow);
    BIND(u32, GetWindow, PFN_GetWindow);
    BIND(u32, MonitorFromWindow, PFN_MonitorFromWindow);
    BIND(u32, GetMonitorInfoW, PFN_GetMonitorInfoW);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, TranslateMessage, PFN_TranslateMessage);
    BIND(u32, DispatchMessageW, PFN_DispatchMessageW);
    BIND(u32, MsgWaitForMultipleObjects, PFN_MsgWaitForMultipleObjects);
    BIND(u32, SetThreadDpiAwarenessContext, PFN_SetThreadDpiAwarenessContext);

    static const wchar_t kClass[] = L"ZeroArrange294Cls";
    static const wchar_t kCbClass[] = L"ZeroArrange294CbCls";
    HINSTANCE hinst = GetModuleHandleW(NULL);

    g_def_wndproc = pDefWindowProcW;
    g_destroy_win = pDestroyWindow;

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.lpfnWndProc   = pDefWindowProcW;
    wc.hInstance     = hinst;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    WNDCLASSEXW cb_wc;
    memset(&cb_wc, 0, sizeof(cb_wc));
    cb_wc.cbSize        = sizeof(cb_wc);
    cb_wc.lpfnWndProc   = callback_race_wndproc;
    cb_wc.hInstance     = hinst;
    cb_wc.lpszClassName = kCbClass;
    CHECK(pRegisterClassExW(&cb_wc) != 0);

    void *saved_dpi = pSetThreadDpiAwarenessContext((void *)(intptr_t)-4); // PerMonitorV2

    HWND desktop   = pGetDesktopWindow();
    HWND shell     = pCreateWindowExW(0, kClass, L"shell", WS_POPUP, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND callout   = pCreateWindowExW(0, kClass, L"callout", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    HWND owner_win = pCreateWindowExW(0, kClass, L"owner", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 40, 40, 240, 180, NULL, NULL, hinst, NULL);
    HWND anchor    = pCreateWindowExW(0, kClass, L"anchor", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 60, 60, 220, 160, NULL, NULL, hinst, NULL);
    CHECK(desktop && shell && callout && owner_win && anchor);

    WorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.fn_create    = pCreateWindowExW;
    wctx.fn_destroy   = pDestroyWindow;
    wctx.fn_is_window = pIsWindow;
    wctx.fn_peek      = pPeekMessageW;
    wctx.fn_translate = pTranslateMessage;
    wctx.fn_dispatch  = pDispatchMessageW;
    wctx.fn_msg_wait  = pMsgWaitForMultipleObjects;
    wctx.hinst        = hinst;
    wctx.cls          = kClass;
    wctx.cb_cls       = kCbClass;
    wctx.ev_ready     = CreateEventW(NULL, TRUE, FALSE, NULL);
    wctx.ev_pump      = CreateEventW(NULL, TRUE, FALSE, NULL);
    wctx.ev_pumped    = CreateEventW(NULL, TRUE, FALSE, NULL);
    wctx.ev_hold      = CreateEventW(NULL, TRUE, FALSE, NULL);
    wctx.ev_held      = CreateEventW(NULL, TRUE, FALSE, NULL);
    wctx.ev_release   = CreateEventW(NULL, TRUE, FALSE, NULL);
    wctx.ev_quit      = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(wctx.ev_ready && wctx.ev_pump && wctx.ev_pumped && wctx.ev_hold && wctx.ev_held && wctx.ev_release && wctx.ev_quit);

    HANDLE hthr = CreateThread(NULL, 0, target_worker_proc, &wctx, 0, NULL);
    CHECK(hthr != NULL);
    CHECK(wait_with_sent(wctx.ev_ready, pPeekMessageW));
    CHECK(wctx.failed == 0 && wctx.target && wctx.child && wctx.fixed && wctx.msg_win && wctx.cb_win);

    HMONITOR hmon = pMonitorFromWindow(wctx.target, MONITOR_DEFAULTTONEAREST);
    CHECK(hmon != NULL);
    MONITORINFO mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = sizeof(mi);
    CHECK(pGetMonitorInfoW(hmon, &mi) == TRUE);
    RECT work = mi.rcWork;
    int mid_x = work.left + (work.right - work.left) / 2;

    RECT left_half  = { work.left, work.top, mid_x, work.bottom };
    RECT right_half = { mid_x, work.top, work.right, work.bottom };
    RECT restore_a  = {
        work.left + 30,
        work.top + 30,
        (work.left + 290 < work.right - 10) ? work.left + 290 : work.right - 10,
        (work.top + 210 < work.bottom - 10) ? work.top + 210 : work.bottom - 10
    };
    RECT restore_b  = {
        work.left + 60,
        work.top + 45,
        (work.left + 320 < work.right - 10) ? work.left + 320 : work.right - 10,
        (work.top + 235 < work.bottom - 10) ? work.top + 235 : work.bottom - 10
    };

    // 1. Invalid handles fail ERROR_INVALID_WINDOW_HANDLE; desktop & message-only preserve LastError.
    SetLastError(0);
    CHECK(pNtUserSetWindowShowState(NULL, 2u, 0u, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(pNtUserSetWindowArrangement(NULL, &left_half, NULL, SWA_NOACTIVATE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0x29400011u);
    CHECK(pOrdSetWindowShowState(desktop, 2u, 0u, NULL) == FALSE);
    CHECK(GetLastError() == 0x29400011u);

    SetLastError(0x29400012u);
    CHECK(pOrdSetWindowArrangement(wctx.msg_win, &left_half, NULL, SWA_NOACTIVATE) == FALSE);
    CHECK(GetLastError() == 0x29400012u);

    // 2. Pre-shell / pre-IAM / pre-callout gates deny with ERROR_ACCESS_DENIED.
    SetLastError(0);
    CHECK(pOrdSetWindowShowState(wctx.target, 3u, 0u, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0);
    CHECK(pOrdSetWindowArrangement(wctx.target, &left_half, NULL, SWA_NOACTIVATE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(pNtUserSetShellWindowEx(shell, shell) == TRUE);
    uint64_t iam_key = 0;
    CHECK(pAcquireIAMKey(&iam_key) == TRUE && iam_key != 0);
    CHECK(pEnableIAMAccess(iam_key, TRUE) == TRUE);

    // IAM without callout still denies.
    SetLastError(0);
    CHECK(pNtUserSetWindowShowState(wctx.target, 3u, 0u, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0);
    CHECK(pNtUserSetWindowArrangement(wctx.target, &left_half, NULL, SWA_NOACTIVATE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(pRegisterWindowArrangementCallout(callout, TRUE) == TRUE);

    // 3. Same-thread, child-window, flags, range, pointer, and work-area validation.
    SetLastError(0);
    CHECK(pNtUserSetWindowShowState(owner_win, 3u, 0u, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetWindowShowState(wctx.child, 3u, 0u, &restore_a) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(pOrdSetWindowShowState(wctx.child, 2u, 0u, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pIsZoomed(wctx.child) == FALSE);

    SetLastError(0);
    CHECK(pNtUserSetWindowArrangement(owner_win, &left_half, NULL, SWA_NOACTIVATE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pOrdSetWindowShowState(wctx.target, 3u, 1u, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_FLAGS);

    SetLastError(0);
    CHECK(pOrdSetWindowShowState(wctx.target, 6u, 0u, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pOrdSetWindowArrangement(wctx.target, &left_half, NULL, 8u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pOrdSetWindowArrangement(wctx.target, &left_half, NULL, SWA_UNSUPPORTED_BIT) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    SetLastError(0);
    CHECK(pNtUserSetWindowArrangement(wctx.target, &left_half, NULL, SWA_UNSUPPORTED_BIT | SWA_NOACTIVATE) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    SetLastError(0);
    CHECK(pOrdSetWindowArrangement(wctx.target, NULL, NULL, SWA_NOACTIVATE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pOrdSetWindowArrangement(wctx.target, &left_half, NULL, SWA_TOGGLE_VERTICAL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    RECT oob = { work.left - 50, work.top, work.left + 100, work.top + 100 };
    SetLastError(0);
    CHECK(pNtUserSetWindowShowState(wctx.target, 3u, 0u, &oob) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    RECT ovf = { INT32_MIN, 0, 1, 100 };
    SetLastError(0);
    CHECK(pNtUserSetWindowShowState(wctx.target, 3u, 0u, &ovf) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetWindowShowState(wctx.target, 3u, 0u, (const RECT *)(uintptr_t)0x1234u) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    void *noacc = VirtualAlloc(NULL, 0x4000u, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
    CHECK(noacc != NULL);
    SetLastError(0);
    CHECK(pNtUserSetWindowShowState(wctx.target, 3u, 0u, (const RECT *)noacc) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);
    SetLastError(0);
    CHECK(pNtUserSetWindowArrangement(wctx.target, (const RECT *)noacc, NULL, SWA_NOACTIVATE) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualFree(noacc, 0, MEM_RELEASE) == TRUE);

    // 4. Arrange target left-half via USER32 #2566 (NOACTIVATE) with unaligned RECT pointers.
    pSetActiveWindow(anchor);
    CHECK(pGetForegroundWindow() == anchor);

    uint8_t unaligned_arr[20];
    uint8_t unaligned_rest[20];
    memset(unaligned_arr, 0, sizeof(unaligned_arr));
    memset(unaligned_rest, 0, sizeof(unaligned_rest));
    memcpy(unaligned_arr + 1, &left_half, sizeof(RECT));
    memcpy(unaligned_rest + 1, &restore_a, sizeof(RECT));

    SetLastError(0x29400013u);
    CHECK(pOrdSetWindowArrangement(
        wctx.target,
        (const RECT *)(unaligned_arr + 1),
        (const RECT *)(unaligned_rest + 1),
        SWA_NOACTIVATE) == TRUE);
    CHECK(GetLastError() == 0x29400013u);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));

    RECT rc, norm;
    CHECK(pIsWindowArranged(wctx.target) == TRUE);
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &left_half));
    CHECK(get_normal_screen_rect(pGetWindowPlacement, wctx.target, &work, &norm) && rect_eq(&norm, &restore_a));
    CHECK(pGetForegroundWindow() == anchor);

    // Overflowing arranged_rect or restore_rect rejected safely without corrupting state.
    CHECK(pNtUserSetWindowArrangement(wctx.target, &ovf, NULL, SWA_NOACTIVATE) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &left_half));
    CHECK(pIsWindowArranged(wctx.target) == TRUE);

    CHECK(pNtUserSetWindowArrangement(wctx.target, &right_half, &ovf, SWA_NOACTIVATE) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &left_half));
    CHECK(pIsWindowArranged(wctx.target) == TRUE);

    // Floating interior rect & full work area (0xd903) rejected by xxxEndSetWindowArrangement.
    RECT floating = { work.left + 40, work.top + 40, work.left + 200, work.top + 180 };
    CHECK(pNtUserSetWindowArrangement(wctx.target, &floating, NULL, SWA_NOACTIVATE) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &left_half));
    CHECK(pIsWindowArranged(wctx.target) == TRUE);

    CHECK(pNtUserSetWindowArrangement(wctx.target, &work, NULL, SWA_NOACTIVATE) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &left_half));

    // Non-WS_THICKFRAME window rejected.
    CHECK(pNtUserSetWindowArrangement(wctx.fixed, &left_half, NULL, SWA_NOACTIVATE) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsWindowArranged(wctx.fixed) == FALSE);

    // 5. Arrange right-half WITH activation (flags == 0) via win32u!NtUserSetWindowArrangement.
    CHECK(pNtUserSetWindowArrangement(wctx.target, &right_half, NULL, 0u) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsWindowArranged(wctx.target) == TRUE);
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &right_half));
    CHECK(pGetForegroundWindow() == wctx.target);

    // 6. Restore from arranged state via USER32 #2579 (show_state = 2, NOACTIVATE).
    pSetActiveWindow(anchor);
    CHECK(pGetForegroundWindow() == anchor);
    CHECK(pOrdSetWindowShowState(wctx.target, 2u, 0u, &restore_b) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsWindowArranged(wctx.target) == FALSE);
    CHECK(pIsZoomed(wctx.target) == FALSE);
    CHECK(pIsIconic(wctx.target) == FALSE);
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &restore_b));
    CHECK(pGetForegroundWindow() == anchor);

    // Normal window restore short-circuits TRUE without overwriting normal rect.
    CHECK(pNtUserSetWindowShowState(wctx.target, 2u, 0u, &restore_a) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &restore_b));
    CHECK(get_normal_screen_rect(pGetWindowPlacement, wctx.target, &work, &norm) && rect_eq(&norm, &restore_b));

    // 7. Maximize NOACTIVATE | NOZORDER (show_state = 5) via win32u!NtUserSetWindowShowState.
    CHECK(pSetWindowPos(anchor, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) == TRUE);
    CHECK(is_above(pGetWindow, anchor, wctx.target) == TRUE);
    CHECK(pNtUserSetWindowShowState(wctx.target, 5u, 0u, &restore_a) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsZoomed(wctx.target) == TRUE);
    CHECK(pIsWindowArranged(wctx.target) == FALSE);
    CHECK(get_normal_screen_rect(pGetWindowPlacement, wctx.target, &work, &norm) && rect_eq(&norm, &restore_a));
    CHECK(pGetForegroundWindow() == anchor);
    CHECK(is_above(pGetWindow, anchor, wctx.target) == TRUE);

    // Already maximized with show_state = 3 still updates rcNormalPosition.
    CHECK(pOrdSetWindowShowState(wctx.target, 3u, 0u, &restore_b) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsZoomed(wctx.target) == TRUE);
    CHECK(get_normal_screen_rect(pGetWindowPlacement, wctx.target, &work, &norm) && rect_eq(&norm, &restore_b));

    // 8. Minimize target, verify retail show_state = 1 sets ERROR_INVALID_SHOWWIN_COMMAND
    //    while updating rcNormalPosition, then restore with show_state = 4.
    CHECK(pShowWindow(wctx.target, SW_MINIMIZE) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsIconic(wctx.target) == TRUE);
    pSetActiveWindow(anchor);
    CHECK(pGetForegroundWindow() == anchor);

    DWORD target_err = 0;
    CHECK(pNtUserSetWindowShowState(wctx.target, 1u, 0u, &restore_b) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, &target_err));
    CHECK(target_err == ERROR_INVALID_SHOWWIN_COMMAND);
    CHECK(pIsZoomed(wctx.target) == FALSE);
    CHECK(pIsIconic(wctx.target) == TRUE);
    CHECK(get_normal_screen_rect(pGetWindowPlacement, wctx.target, &work, &norm) && rect_eq(&norm, &restore_b));

    CHECK(pOrdSetWindowShowState(wctx.target, 4u, 0u, &restore_a) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsIconic(wctx.target) == FALSE);
    CHECK(pIsZoomed(wctx.target) == FALSE);
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &restore_a));
    CHECK(pGetForegroundWindow() == anchor);

    // 9. Vertical semi-maximize toggle (SWA_NOACTIVATE vs activating) and restore.
    RECT pre_vert;
    CHECK(pGetWindowRect(wctx.target, &pre_vert) == TRUE);
    pSetActiveWindow(anchor);
    CHECK(pGetForegroundWindow() == anchor);
    CHECK(pOrdSetWindowArrangement(wctx.target, NULL, NULL, SWA_TOGGLE_VERTICAL | SWA_NOACTIVATE) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsWindowArranged(wctx.target) == TRUE);
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE);
    CHECK(rc.left == pre_vert.left && rc.right == pre_vert.right);
    CHECK(rc.top == work.top && rc.bottom == work.bottom);
    CHECK(pGetForegroundWindow() == anchor);

    CHECK(pNtUserSetWindowArrangement(wctx.target, NULL, NULL, SWA_TOGGLE_VERTICAL) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsWindowArranged(wctx.target) == FALSE);
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &pre_vert));
    CHECK(pGetForegroundWindow() == wctx.target);

    // 9b. Stale IAM grant revocation & same-HWND callout re-registration abort queued execution.
    ResetEvent(wctx.ev_held);
    ResetEvent(wctx.ev_release);
    SetEvent(wctx.ev_hold);
    CHECK(WaitForSingleObject(wctx.ev_held, 5000u) == WAIT_OBJECT_0);
    CHECK(pNtUserSetWindowArrangement(wctx.target, &left_half, &restore_a, SWA_NOACTIVATE) == TRUE);
    CHECK(pNtUserSetWindowShowState(wctx.target, 3u, 0u, NULL) == TRUE);
    CHECK(pEnableIAMAccess(iam_key, FALSE) == TRUE);
    SetEvent(wctx.ev_release);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsWindowArranged(wctx.target) == FALSE);
    CHECK(pIsZoomed(wctx.target) == FALSE);
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &pre_vert));
    CHECK(pEnableIAMAccess(iam_key, TRUE) == TRUE);

    // Same-HWND callout re-registration under SWMB_SIZING expires queued callbacks.
    CHECK(pNtUserEnableShellWindowManagementBehavior(0x40u, 0x40u) == TRUE);
    ResetEvent(wctx.ev_held);
    ResetEvent(wctx.ev_release);
    SetEvent(wctx.ev_hold);
    CHECK(WaitForSingleObject(wctx.ev_held, 5000u) == WAIT_OBJECT_0);
    CHECK(pNtUserSetWindowArrangement(wctx.target, &left_half, &restore_a, SWA_NOACTIVATE) == TRUE);
    CHECK(pNtUserSetWindowShowState(wctx.target, 3u, 0u, NULL) == TRUE);
    CHECK(pRegisterWindowArrangementCallout(callout, FALSE) == TRUE);
    CHECK(pRegisterWindowArrangementCallout(callout, TRUE) == TRUE);
    CHECK(pNtUserEnableShellWindowManagementBehavior(0x40u, 0x40u) == TRUE);
    SetEvent(wctx.ev_release);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsWindowArranged(wctx.target) == FALSE);
    CHECK(pIsZoomed(wctx.target) == FALSE);
    CHECK(pGetWindowRect(wctx.target, &rc) == TRUE && rect_eq(&rc, &pre_vert));
    CHECK(pNtUserEnableShellWindowManagementBehavior(0x40u, 0u) == TRUE);

    // 9c. Callback veto & races: WM_WINDOWPOSCHANGING veto preserves arranged/normal state
    //     and skips activation; clamping & WM_WINDOWPOSCHANGED teardown stay consistent.
    CHECK(pNtUserSetWindowArrangement(wctx.cb_win, &left_half, &restore_a, SWA_NOACTIVATE) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsWindowArranged(wctx.cb_win) == TRUE);
    CHECK(pGetWindowRect(wctx.cb_win, &rc) == TRUE && rect_eq(&rc, &left_half));
    CHECK(get_normal_screen_rect(pGetWindowPlacement, wctx.cb_win, &work, &norm) && rect_eq(&norm, &restore_a));

    pSetActiveWindow(anchor);
    CHECK(pGetForegroundWindow() == anchor);
    g_cb_mode = 3;
    CHECK(pNtUserSetWindowArrangement(wctx.cb_win, &right_half, &restore_b, 0u) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    g_cb_mode = 0;
    CHECK(pIsWindowArranged(wctx.cb_win) == TRUE);
    CHECK(pGetWindowRect(wctx.cb_win, &rc) == TRUE && rect_eq(&rc, &left_half));
    CHECK(get_normal_screen_rect(pGetWindowPlacement, wctx.cb_win, &work, &norm) && rect_eq(&norm, &restore_a));
    CHECK(pGetForegroundWindow() == anchor);

    g_cb_mode = 3;
    CHECK(pOrdSetWindowShowState(wctx.cb_win, 2u, 0u, NULL) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    g_cb_mode = 0;
    CHECK(pIsWindowArranged(wctx.cb_win) == TRUE);
    CHECK(pGetWindowRect(wctx.cb_win, &rc) == TRUE && rect_eq(&rc, &left_half));

    CHECK(pOrdSetWindowShowState(wctx.cb_win, 2u, 0u, &restore_a) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsWindowArranged(wctx.cb_win) == FALSE);
    CHECK(pGetWindowRect(wctx.cb_win, &rc) == TRUE && rect_eq(&rc, &restore_a));

    CHECK(pOrdSetWindowArrangement(wctx.cb_win, NULL, NULL, SWA_TOGGLE_VERTICAL | SWA_NOACTIVATE) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    RECT cb_vert;
    CHECK(pIsWindowArranged(wctx.cb_win) == TRUE);
    CHECK(pGetWindowRect(wctx.cb_win, &cb_vert) == TRUE);

    pSetActiveWindow(anchor);
    CHECK(pGetForegroundWindow() == anchor);
    g_cb_mode = 3;
    CHECK(pNtUserSetWindowArrangement(wctx.cb_win, NULL, NULL, SWA_TOGGLE_VERTICAL) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    g_cb_mode = 0;
    CHECK(pIsWindowArranged(wctx.cb_win) == TRUE);
    CHECK(pGetWindowRect(wctx.cb_win, &rc) == TRUE && rect_eq(&rc, &cb_vert));
    CHECK(pGetForegroundWindow() == anchor);

    CHECK(pNtUserSetWindowArrangement(wctx.cb_win, NULL, NULL, SWA_TOGGLE_VERTICAL | SWA_NOACTIVATE) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsWindowArranged(wctx.cb_win) == FALSE);
    CHECK(pGetWindowRect(wctx.cb_win, &rc) == TRUE && rect_eq(&rc, &restore_a));

    pSetActiveWindow(anchor);
    CHECK(pGetForegroundWindow() == anchor);
    g_cb_mode = 3;
    CHECK(pNtUserSetWindowArrangement(wctx.cb_win, NULL, NULL, SWA_TOGGLE_VERTICAL) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    g_cb_mode = 0;
    CHECK(pIsWindowArranged(wctx.cb_win) == FALSE);
    CHECK(pGetWindowRect(wctx.cb_win, &rc) == TRUE && rect_eq(&rc, &restore_a));
    CHECK(get_normal_screen_rect(pGetWindowPlacement, wctx.cb_win, &work, &norm) && rect_eq(&norm, &restore_a));
    CHECK(pGetForegroundWindow() == anchor);

    pSetActiveWindow(anchor);
    CHECK(pGetForegroundWindow() == anchor);
    g_cb_mode = 1;
    CHECK(pNtUserSetWindowArrangement(wctx.cb_win, &left_half, &restore_b, 0u) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    g_cb_mode = 0;
    CHECK(pIsWindowArranged(wctx.cb_win) == FALSE);
    CHECK(pGetWindowRect(wctx.cb_win, &rc) == TRUE && (rc.right - rc.left) == 120 && (rc.bottom - rc.top) == 120);
    /* A normal, unsnapped window reports its actual callback-adjusted
       rectangle, not the restore proposal for the rejected arrangement. */
    CHECK(get_normal_screen_rect(pGetWindowPlacement, wctx.cb_win, &work, &norm) && rect_eq(&norm, &rc));
    CHECK(pGetForegroundWindow() == anchor);

    pSetActiveWindow(anchor);
    CHECK(pGetForegroundWindow() == anchor);
    g_cb_mode = 2;
    CHECK(pNtUserSetWindowArrangement(wctx.cb_win, &left_half, &restore_a, 0u) == TRUE);
    CHECK(pump_worker(&wctx, pPeekMessageW, pTranslateMessage, pDispatchMessageW, pMsgWaitForMultipleObjects, NULL));
    CHECK(pIsWindow(wctx.cb_win) == FALSE);
    CHECK(pGetForegroundWindow() != wctx.cb_win);

    // 10. Unregister callout -> immediate ERROR_ACCESS_DENIED on both syscalls/ordinals.
    CHECK(pRegisterWindowArrangementCallout(callout, FALSE) == TRUE);
    SetLastError(0);
    CHECK(pOrdSetWindowShowState(wctx.target, 3u, 0u, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0);
    CHECK(pOrdSetWindowArrangement(wctx.target, &left_half, NULL, SWA_NOACTIVATE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetEvent(wctx.ev_quit);
    CHECK(wait_with_sent(hthr, pPeekMessageW));
    CHECK(CloseHandle(hthr));
    CHECK(CloseHandle(wctx.ev_ready));
    CHECK(CloseHandle(wctx.ev_pump));
    CHECK(CloseHandle(wctx.ev_pumped));
    CHECK(CloseHandle(wctx.ev_hold));
    CHECK(CloseHandle(wctx.ev_held));
    CHECK(CloseHandle(wctx.ev_release));
    CHECK(CloseHandle(wctx.ev_quit));

    CHECK(pDestroyWindow(anchor) == TRUE);
    CHECK(pDestroyWindow(owner_win) == TRUE);
    CHECK(pDestroyWindow(callout) == TRUE);
    CHECK(pDestroyWindow(shell) == TRUE);
    CHECK(pUnregisterClassW(kCbClass, hinst) == TRUE);
    CHECK(pUnregisterClassW(kClass, hinst) == TRUE);
    pSetThreadDpiAwarenessContext(saved_dpi);

    puts("PASS zero_arrange294");
    return 0;
}
