// Verified Win64 dynamic guest test for Shell Window Management async window
// tracking info and custom dock-target registration syscalls (win32u/async298.rs):
//   - win32u!NtUserGetWindowTrackInfoAsync(HWND) -> BOOL
//   - user32!#2581 (-noname GetWindowTrackInfoAsync)
//   - win32u!NtUserRegisterForCustomDockTargets(HWND) -> BOOL
//   - user32!RegisterForCustomDockTargets (#2667 named export)
//
// Retail Win64 PE/PDB evidence:
// - Windows 11 10.0.26100.863 win32kfull.sys (PDB AD4A432B6CF0B6268BFD5143A39F4EFA1),
//   corroborated in 10.0.22000.194 (0E4E8B01F7167A60959DC0F32707024D1) and
//   Windows 10 10.0.19041.329 (EEB95C9DABEA359AD2AAC0227B24AF701):
//   - NtUserGetWindowTrackInfoAsync (26100 0x2a1470, 22000 0x101e80, 19041 0x69d30):
//     ValidateHwnd (1400) -> IAMThreadAccessGranted (5) -> same-thread rejection (5) ->
//     hung check (5) -> WindowSubjectToBehavior(pwnd, 0x40, 1, 1) (0x8452c / IsTrayWindow
//     0x85074, 5) -> async target-thread xxxEndGetWidnowTrackInfoAsync (0x2d2b9c) ->
//     WM_GETMINMAXINFO (0x0024) -> TransformWindowTrackInfo (0x2c5690, dir=0) ->
//     WM_SHELLWINDOWMANAGEMENTNOTIFY (0x0342, 0x50 bytes, type=1) to spwndSwmCallout.
//   - NtUserRegisterForCustomDockTargets (26100 0x189980):
//     IAMThreadAccessGranted (5) -> ValidateHwnd (ERROR_INVALID_PARAMETER = 87) ->
//     gpqForeground->spwndActive->pti->pMoveSizeData (5023) ->
//     SHData_SetCustomDockTargetWindow (0x189d2c: message-only, caller-owned,
//     PM DPI (dpi&0xf)==2, cross-thread from dragged window, mouse move cmd==9,
//     fMoveWithArrangement 0x200, active (0x8008==0x8000), single live target) ->
//     live CallShell::xxxArrangementInfoHandler (0x1888e8, WM_SHELLWINDOWMANAGEMENTCALLOUT
//     0x0341, 0x68 bytes, type=0), hit-region suppression, ResetArrangement (0x0342
//     type=3) on monitor-edge transition, and drop snap to validated custom rect.
// - Retail user32.dll (10.0.10240.18394, 10.0.26100.712, 10.0.28000.1516):
//   - #2581 (-noname GetWindowTrackInfoAsync): zero ordinal reuse TH1..28000.
//   - #2667 (named RegisterForCustomDockTargets): direct jmp to win32u.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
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
#ifndef HWND_MESSAGE
#define HWND_MESSAGE ((HWND)(intptr_t)-3)
#endif
#ifndef WS_EX_APPWINDOW
#define WS_EX_APPWINDOW 0x00040000u
#endif
#ifndef WM_GETMINMAXINFO
#define WM_GETMINMAXINFO 0x0024u
#endif
#ifndef WM_NCLBUTTONDOWN
#define WM_NCLBUTTONDOWN 0x00A1u
#endif
#ifndef WM_KEYDOWN
#define WM_KEYDOWN 0x0100u
#endif
#ifndef WM_SYSCOMMAND
#define WM_SYSCOMMAND 0x0112u
#endif
#ifndef WM_MOUSEMOVE
#define WM_MOUSEMOVE 0x0200u
#endif
#ifndef WM_LBUTTONUP
#define WM_LBUTTONUP 0x0202u
#endif
#ifndef WM_SHELLWINDOWMANAGEMENTCALLOUT
#define WM_SHELLWINDOWMANAGEMENTCALLOUT 0x0341u
#endif
#ifndef WM_SHELLWINDOWMANAGEMENTNOTIFY
#define WM_SHELLWINDOWMANAGEMENTNOTIFY 0x0342u
#endif
#ifndef SC_MOVE
#define SC_MOVE 0xF010u
#endif
#ifndef HTCAPTION
#define HTCAPTION 2u
#endif
#ifndef HTRIGHT
#define HTRIGHT 11u
#endif
#ifndef VK_ESCAPE
#define VK_ESCAPE 0x1Bu
#endif
#ifndef PM_NOREMOVE
#define PM_NOREMOVE 0x0000u
#endif
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
#endif
#ifndef MONITOR_DEFAULTTONEAREST
#define MONITOR_DEFAULTTONEAREST 2u
#endif

typedef struct {
    HWND     hwnd;
    uint32_t notification_type;
    uint32_t reserved_0c;
    SIZE     min_track;
    SIZE     max_track;
    uint16_t dpi;
    uint8_t  reserved_22[0x2e];
} SWM_NOTIFY_INFO;

typedef struct {
    HWND     hwnd;
    uint32_t message_type;
    uint32_t reserved_0c;
    POINT    pt;
    uint32_t modifiers;
    uint32_t input_device_type;
    uint32_t out_result;
    RECT     out_rect;
    uint32_t out_has_hit_region;
    RECT     out_hit_rect;
    uint32_t out_shrink_width;
    uint32_t reserved_4c;
    HWND     out_insert_after;
    uint32_t out_arrange_flags;
    uint8_t  reserved_5c[0x0c];
} SWM_ARRANGEMENT_CALLOUT_INFO;

_Static_assert(sizeof(SWM_NOTIFY_INFO) == 0x50, "SWM_NOTIFY_INFO must be 0x50 bytes");
_Static_assert(sizeof(SWM_ARRANGEMENT_CALLOUT_INFO) == 0x68, "SWM_ARRANGEMENT_CALLOUT_INFO must be 0x68 bytes");

typedef BOOL    (WINAPI *PFN_NtUserSetShellWindowEx)(HWND, HWND);
typedef BOOL    (WINAPI *PFN_NtUserAcquireIAMKey)(uint64_t *);
typedef BOOL    (WINAPI *PFN_NtUserEnableIAMAccess)(const uint64_t *, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserRegisterWindowArrangementCallout)(HWND, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserEnableShellWindowManagementBehavior)(ULONG, ULONG);
typedef BOOL    (WINAPI *PFN_GetWindowTrackInfoAsync)(HWND);
typedef BOOL    (WINAPI *PFN_RegisterForCustomDockTargets)(HWND);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *PFN_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *PFN_GetWindowRect)(HWND, LPRECT);
typedef BOOL    (WINAPI *PFN_ScreenToClient)(HWND, LPPOINT);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef BOOL    (WINAPI *PFN_IsWindow)(HWND);
typedef BOOL    (WINAPI *PFN_IsWindowArranged)(HWND);
typedef BOOL    (WINAPI *PFN_SetForegroundWindow)(HWND);
typedef HMONITOR (WINAPI *PFN_MonitorFromWindow)(HWND, DWORD);
typedef BOOL    (WINAPI *PFN_GetMonitorInfoW)(HMONITOR, LPMONITORINFO);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef void *  (WINAPI *PFN_SetThreadDpiAwarenessContext)(void *);

static PFN_DefWindowProcW g_def_wnd_proc = NULL;
static PFN_DestroyWindow  g_destroy_window = NULL;
static PFN_ScreenToClient g_screen_to_client = NULL;

static volatile unsigned  g_mmi_count = 0;
static volatile LONG      g_mmi_min_x = 250;
static volatile LONG      g_mmi_min_y = 170;
static volatile LONG      g_mmi_max_x = 910;
static volatile LONG      g_mmi_max_y = 670;
static volatile int       g_mmi_destroy_self = 0;

static volatile unsigned  g_notify_count = 0;
static volatile HWND      g_notify_hwnd = NULL;
static volatile uint32_t  g_notify_type = 0;
static volatile LONG      g_notify_min_x = 0;
static volatile LONG      g_notify_min_y = 0;
static volatile LONG      g_notify_max_x = 0;
static volatile LONG      g_notify_max_y = 0;
static volatile uint32_t  g_notify_dpi = 0;

static volatile unsigned  g_dock_callout_count = 0;
static volatile HWND      g_dock_last_hwnd = NULL;
static volatile uint32_t  g_dock_last_type = 99u;
static volatile LONG      g_dock_last_x = 0;
static volatile LONG      g_dock_last_y = 0;
static volatile unsigned  g_dock_reset_count = 0;
static volatile uint32_t  g_dock_out_result = 1u;
static RECT               g_dock_out_rect = { 0, 0, 0, 0 };
static volatile int       g_dock_use_hit = 0;
static RECT               g_dock_hit_rect = { 0, 0, 0, 0 };

static LPARAM make_xy(int x, int y) {
    return (LPARAM)(((uint32_t)(uint16_t)(int16_t)x) | (((uint32_t)(uint16_t)(int16_t)y) << 16));
}

static LPARAM client_xy(HWND hwnd, int sx, int sy) {
    POINT pt;
    pt.x = sx;
    pt.y = sy;
    if (!g_screen_to_client(hwnd, &pt)) exit(1);
    return make_xy(pt.x, pt.y);
}

static LRESULT CALLBACK mmi_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_GETMINMAXINFO && lp != 0) {
        g_mmi_count++;
        if (g_mmi_destroy_self) {
            g_mmi_destroy_self = 0;
            g_destroy_window(hwnd);
            return 0;
        }
        MINMAXINFO *mmi = (MINMAXINFO *)(uintptr_t)lp;
        mmi->ptMinTrackSize.x = g_mmi_min_x;
        mmi->ptMinTrackSize.y = g_mmi_min_y;
        mmi->ptMaxTrackSize.x = g_mmi_max_x;
        mmi->ptMaxTrackSize.y = g_mmi_max_y;
        return 0;
    }
    return g_def_wnd_proc(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK callout_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_SHELLWINDOWMANAGEMENTNOTIFY && wp == 0 && lp != 0) {
        const SWM_NOTIFY_INFO *info = (const SWM_NOTIFY_INFO *)(uintptr_t)lp;
        g_notify_hwnd  = info->hwnd;
        g_notify_type  = info->notification_type;
        g_notify_min_x = info->min_track.cx;
        g_notify_min_y = info->min_track.cy;
        g_notify_max_x = info->max_track.cx;
        g_notify_max_y = info->max_track.cy;
        g_notify_dpi   = info->dpi;
        g_notify_count++;
        return 0;
    }
    return g_def_wnd_proc(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK custom_dock_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_SHELLWINDOWMANAGEMENTCALLOUT && wp == 0 && lp != 0) {
        SWM_ARRANGEMENT_CALLOUT_INFO *info = (SWM_ARRANGEMENT_CALLOUT_INFO *)(uintptr_t)lp;
        g_dock_last_hwnd = info->hwnd;
        g_dock_last_type = info->message_type;
        g_dock_last_x    = info->pt.x;
        g_dock_last_y    = info->pt.y;
        g_dock_callout_count++;

        info->out_result = g_dock_out_result;
        info->out_rect.left   = g_dock_out_rect.left;
        info->out_rect.top    = g_dock_out_rect.top;
        info->out_rect.right  = g_dock_out_rect.right;
        info->out_rect.bottom = g_dock_out_rect.bottom;
        if (g_dock_use_hit) {
            info->out_has_hit_region = 1u;
            info->out_hit_rect.left   = g_dock_hit_rect.left;
            info->out_hit_rect.top    = g_dock_hit_rect.top;
            info->out_hit_rect.right  = g_dock_hit_rect.right;
            info->out_hit_rect.bottom = g_dock_hit_rect.bottom;
        } else {
            info->out_has_hit_region = 0u;
        }
        return 1;
    }
    if (msg == WM_SHELLWINDOWMANAGEMENTNOTIFY && wp == 0 && lp != 0) {
        const SWM_NOTIFY_INFO *info = (const SWM_NOTIFY_INFO *)(uintptr_t)lp;
        if (info->notification_type == 3u) {
            g_dock_reset_count++;
        }
        return 0;
    }
    return g_def_wnd_proc(hwnd, msg, wp, lp);
}

enum {
    OP_NONE = 0,
    OP_PUMP = 1,
    OP_START_RESIZE = 2,
    OP_START_KB_MOVE = 3,
    OP_START_FIXED_MOVE = 4,
    OP_START_MOUSE_MOVE = 5,
    OP_MOVE_TO = 6,
    OP_DROP_AT = 7,
    OP_CANCEL = 8,
    OP_QUIT = 9
};

typedef struct {
    PFN_CreateWindowExW              fn_create;
    PFN_DestroyWindow                fn_destroy;
    PFN_SendMessageW                 fn_send;
    PFN_GetWindowRect                fn_get_rect;
    PFN_IsWindow                     fn_is_window;
    PFN_SetForegroundWindow          fn_set_fg;
    PFN_PeekMessageW                 fn_peek;
    PFN_SetThreadDpiAwarenessContext fn_set_dpi;
    HINSTANCE                        hinst;
    const wchar_t                   *mmi_cls;
    const wchar_t                   *plain_cls;
    HANDLE                           ev_ready;
    HANDLE                           ev_cmd;
    HANDLE                           ev_done;
    volatile int                     op;
    volatile int                     arg_x;
    volatile int                     arg_y;
    HWND                             target;
    HWND                             no_max;
    HWND                             tool;
    HWND                             app_tool;
    HWND                             suicide;
    HWND                             fixed;
    HWND                             other_msg;
    volatile int                     failed;
} WorkerCtx;

static void worker_drain(PFN_PeekMessageW fn_peek) {
    MSG msg;
    /* Peek dispatches all sent work. Unvalidated paint stays pending. */
    fn_peek(&msg, NULL, 0u, 0u, PM_NOREMOVE);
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

static DWORD WINAPI worker_thread_proc(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    ctx->failed = 0;

    void *prev_dpi = ctx->fn_set_dpi((void *)(intptr_t)-4);
    MSG dummy;
    ctx->fn_peek(&dummy, NULL, 0u, 0u, PM_NOREMOVE);

    ctx->target = ctx->fn_create(
        0u, ctx->mmi_cls, L"async_target", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        100, 100, 320, 220, NULL, NULL, ctx->hinst, NULL);
    ctx->no_max = ctx->fn_create(
        0u, ctx->mmi_cls, L"async_nomax", WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_VISIBLE,
        120, 120, 260, 180, NULL, NULL, ctx->hinst, NULL);
    ctx->tool = ctx->fn_create(
        WS_EX_TOOLWINDOW, ctx->mmi_cls, L"async_tool", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        130, 130, 260, 180, NULL, NULL, ctx->hinst, NULL);
    ctx->app_tool = ctx->fn_create(
        WS_EX_TOOLWINDOW | WS_EX_APPWINDOW, ctx->mmi_cls, L"async_apptool", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        140, 140, 260, 180, NULL, NULL, ctx->hinst, NULL);
    ctx->suicide = ctx->fn_create(
        0u, ctx->mmi_cls, L"async_suicide", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        150, 150, 260, 180, NULL, NULL, ctx->hinst, NULL);
    ctx->fixed = ctx->fn_create(
        0u, ctx->plain_cls, L"async_fixed", WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
        160, 160, 260, 180, NULL, NULL, ctx->hinst, NULL);
    ctx->other_msg = ctx->fn_create(
        0u, ctx->plain_cls, L"async_other_msg", 0u,
        0, 0, 0, 0, HWND_MESSAGE, NULL, ctx->hinst, NULL);

    if (!ctx->target || !ctx->no_max || !ctx->tool || !ctx->app_tool
        || !ctx->suicide || !ctx->fixed || !ctx->other_msg) {
        ctx->failed = 1;
        SetEvent(ctx->ev_ready);
        ctx->fn_set_dpi(prev_dpi);
        return 1u;
    }
    worker_drain(ctx->fn_peek);
    SetEvent(ctx->ev_ready);

    HWND active = ctx->target;
    for (;;) {
        /* Keep queued tracking requests pending until the explicit pump. */
        if (WaitForSingleObject(ctx->ev_cmd, 10000u) != WAIT_OBJECT_0) {
            ctx->failed = 3;
            break;
        }
        int op = ctx->op;
        int ax = ctx->arg_x;
        int ay = ctx->arg_y;
        ctx->op = OP_NONE;

        if (op == OP_QUIT) {
            worker_drain(ctx->fn_peek);
            SetEvent(ctx->ev_done);
            break;
        } else if (op == OP_PUMP) {
            worker_drain(ctx->fn_peek);
        } else if (op == OP_START_RESIZE) {
            RECT r;
            active = ctx->target;
            ctx->fn_get_rect(active, &r);
            ctx->fn_send(active, WM_NCLBUTTONDOWN, HTRIGHT, make_xy(r.right - 1, (r.top + r.bottom) / 2));
        } else if (op == OP_START_KB_MOVE) {
            active = ctx->target;
            ctx->fn_set_fg(active);
            ctx->fn_send(active, WM_SYSCOMMAND, SC_MOVE, 0);
        } else if (op == OP_START_FIXED_MOVE) {
            RECT r;
            active = ctx->fixed;
            ctx->fn_get_rect(active, &r);
            ctx->fn_send(active, WM_NCLBUTTONDOWN, HTCAPTION, make_xy(r.left + 40, r.top + 8));
        } else if (op == OP_START_MOUSE_MOVE) {
            RECT r;
            active = ctx->target;
            ctx->fn_get_rect(active, &r);
            ctx->fn_send(active, WM_NCLBUTTONDOWN, HTCAPTION, make_xy(r.left + 40, r.top + 8));
        } else if (op == OP_MOVE_TO) {
            ctx->fn_send(active, WM_MOUSEMOVE, 1, client_xy(active, ax, ay));
        } else if (op == OP_DROP_AT) {
            ctx->fn_send(active, WM_LBUTTONUP, 0, client_xy(active, ax, ay));
        } else if (op == OP_CANCEL) {
            ctx->fn_send(active, WM_KEYDOWN, VK_ESCAPE, 1);
        }
        worker_drain(ctx->fn_peek);
        SetEvent(ctx->ev_done);
    }

    ctx->fn_destroy(ctx->other_msg);
    ctx->fn_destroy(ctx->fixed);
    if (ctx->fn_is_window(ctx->suicide)) ctx->fn_destroy(ctx->suicide);
    ctx->fn_destroy(ctx->app_tool);
    ctx->fn_destroy(ctx->tool);
    ctx->fn_destroy(ctx->no_max);
    ctx->fn_destroy(ctx->target);
    ctx->fn_set_dpi(prev_dpi);
    return (DWORD)ctx->failed;
}

static BOOL run_worker_op(WorkerCtx *ctx, int op, int x, int y, PFN_PeekMessageW fn_peek) {
    ctx->arg_x = x;
    ctx->arg_y = y;
    ctx->op = op;
    if (!SetEvent(ctx->ev_cmd)) return FALSE;
    if (!wait_with_sent(ctx->ev_done, fn_peek)) return FALSE;
    MSG msg;
    fn_peek(&msg, NULL, 0u, 0u, PM_NOREMOVE);
    return TRUE;
}

static BOOL rect_eq(const RECT *a, const RECT *b) {
    return a->left == b->left && a->top == b->top && a->right == b->right && a->bottom == b->bottom;
}

int main(void) {
    HMODULE k32  = GetModuleHandleA("kernel32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(k32 && w32u && u32);
    CHECK(is_port_builtin(k32) && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserSetShellWindowEx, PFN_NtUserSetShellWindowEx);
    BIND(w32u, NtUserAcquireIAMKey, PFN_NtUserAcquireIAMKey);
    BIND(w32u, NtUserEnableIAMAccess, PFN_NtUserEnableIAMAccess);
    BIND(w32u, NtUserRegisterWindowArrangementCallout, PFN_NtUserRegisterWindowArrangementCallout);
    BIND(w32u, NtUserEnableShellWindowManagementBehavior, PFN_NtUserEnableShellWindowManagementBehavior);
    BIND(w32u, NtUserGetWindowTrackInfoAsync, PFN_GetWindowTrackInfoAsync);
    BIND(w32u, NtUserRegisterForCustomDockTargets, PFN_RegisterForCustomDockTargets);

    BIND_ORD(u32, 2581, pOrdGetWindowTrackInfoAsync, PFN_GetWindowTrackInfoAsync);
    BIND(u32, RegisterForCustomDockTargets, PFN_RegisterForCustomDockTargets);
    BIND_ORD(u32, 2667, pOrdRegisterForCustomDockTargets, PFN_RegisterForCustomDockTargets);
    CHECK((void *)pRegisterForCustomDockTargets == (void *)pOrdRegisterForCustomDockTargets);

    // Confirm -noname hygiene for #2581 on USER32.
    CHECK(GetProcAddress(u32, "GetWindowTrackInfoAsync") == NULL);
    CHECK(GetProcAddress(u32, "NtUserGetWindowTrackInfoAsync") == NULL);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, SendMessageW, PFN_SendMessageW);
    BIND(u32, GetWindowRect, PFN_GetWindowRect);
    BIND(u32, ScreenToClient, PFN_ScreenToClient);
    BIND(u32, GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(u32, IsWindow, PFN_IsWindow);
    BIND(u32, IsWindowArranged, PFN_IsWindowArranged);
    BIND(u32, SetForegroundWindow, PFN_SetForegroundWindow);
    BIND(u32, MonitorFromWindow, PFN_MonitorFromWindow);
    BIND(u32, GetMonitorInfoW, PFN_GetMonitorInfoW);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, SetThreadDpiAwarenessContext, PFN_SetThreadDpiAwarenessContext);

    g_def_wnd_proc     = pDefWindowProcW;
    g_destroy_window   = pDestroyWindow;
    g_screen_to_client = pScreenToClient;

    static const wchar_t kPlainCls[]   = L"ZeroAsync298Plain";
    static const wchar_t kMmiCls[]     = L"ZeroAsync298Mmi";
    static const wchar_t kCalloutCls[] = L"ZeroAsync298Callout";
    static const wchar_t kDockCls[]    = L"ZeroAsync298Dock";
    HINSTANCE hinst = GetModuleHandleW(NULL);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.hInstance     = hinst;
    wc.lpfnWndProc   = pDefWindowProcW;
    wc.lpszClassName = kPlainCls;
    CHECK(pRegisterClassExW(&wc) != 0);

    wc.lpfnWndProc   = mmi_wndproc;
    wc.lpszClassName = kMmiCls;
    CHECK(pRegisterClassExW(&wc) != 0);

    wc.lpfnWndProc   = callout_wndproc;
    wc.lpszClassName = kCalloutCls;
    CHECK(pRegisterClassExW(&wc) != 0);

    wc.lpfnWndProc   = custom_dock_wndproc;
    wc.lpszClassName = kDockCls;
    CHECK(pRegisterClassExW(&wc) != 0);

    void *saved_dpi = pSetThreadDpiAwarenessContext((void *)(intptr_t)-4);

    HWND desktop  = pGetDesktopWindow();
    HWND shell    = pCreateWindowExW(0u, kPlainCls, L"shell", WS_POPUP, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND callout  = pCreateWindowExW(0u, kCalloutCls, L"callout", 0u, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    HWND dock1    = pCreateWindowExW(0u, kDockCls, L"dock1", 0u, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    HWND dock2    = pCreateWindowExW(0u, kDockCls, L"dock2", 0u, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    HWND dock3    = pCreateWindowExW(0u, kDockCls, L"dock3", 0u, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    HWND same_win = pCreateWindowExW(0u, kMmiCls, L"same", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 40, 40, 300, 200, NULL, NULL, hinst, NULL);

    pSetThreadDpiAwarenessContext((void *)(intptr_t)-1);
    HWND dock_unaware = pCreateWindowExW(0u, kDockCls, L"dock_unaware", 0u, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    pSetThreadDpiAwarenessContext((void *)(intptr_t)-4);

    CHECK(desktop && shell && callout && dock1 && dock2 && dock3 && same_win && dock_unaware);

    WorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.fn_create    = pCreateWindowExW;
    wctx.fn_destroy   = pDestroyWindow;
    wctx.fn_send      = pSendMessageW;
    wctx.fn_get_rect  = pGetWindowRect;
    wctx.fn_is_window = pIsWindow;
    wctx.fn_set_fg    = pSetForegroundWindow;
    wctx.fn_peek      = pPeekMessageW;
    wctx.fn_set_dpi   = pSetThreadDpiAwarenessContext;
    wctx.hinst        = hinst;
    wctx.mmi_cls      = kMmiCls;
    wctx.plain_cls    = kPlainCls;
    wctx.ev_ready     = CreateEventW(NULL, FALSE, FALSE, NULL);
    wctx.ev_cmd       = CreateEventW(NULL, FALSE, FALSE, NULL);
    wctx.ev_done      = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(wctx.ev_ready && wctx.ev_cmd && wctx.ev_done);

    HANDLE hthr = CreateThread(NULL, 0u, worker_thread_proc, &wctx, 0u, NULL);
    CHECK(hthr != NULL);
    CHECK(wait_with_sent(wctx.ev_ready, pPeekMessageW));
    CHECK(wctx.failed == 0);

    // ---- Part 1: Pre-IAM gate checks ----
    // TrackInfoAsync validates HWND first (1400), then IAM (5).
    SetLastError(0u);
    CHECK(pNtUserGetWindowTrackInfoAsync(NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0u);
    CHECK(pOrdGetWindowTrackInfoAsync((HWND)(uintptr_t)0xDEAD1234u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0u);
    CHECK(pNtUserGetWindowTrackInfoAsync(wctx.target) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // RegisterForCustomDockTargets checks IAM BEFORE ValidateHwnd (5 even on NULL).
    SetLastError(0u);
    CHECK(pNtUserRegisterForCustomDockTargets(NULL) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0u);
    CHECK(pRegisterForCustomDockTargets(dock1) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Establish genuine guest shell + IAM + callout.
    CHECK(pNtUserSetShellWindowEx(shell, shell) == TRUE);
    uint64_t iam_key = 0u;
    CHECK(pNtUserAcquireIAMKey(&iam_key) == TRUE && iam_key != 0u);
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);
    CHECK(pNtUserRegisterWindowArrangementCallout(callout, TRUE) == TRUE);

    // ---- Part 2: NtUserGetWindowTrackInfoAsync / user32!#2581 ----
    // Before enabling SWM 0x40 -> ERROR_ACCESS_DENIED (5).
    SetLastError(0u);
    CHECK(pNtUserGetWindowTrackInfoAsync(wctx.target) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(pNtUserEnableShellWindowManagementBehavior(0x40u, 0x40u) == TRUE);

    // Same-thread, non-MAXIMIZEBOX, toolwindow, message-only, desktop -> denied (5).
    HWND bad_track[5] = { same_win, wctx.no_max, wctx.tool, wctx.other_msg, desktop };
    for (int i = 0; i < 5; ++i) {
        SetLastError(0u);
        CHECK(pOrdGetWindowTrackInfoAsync(bad_track[i]) == FALSE);
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    }

    // Genuine cross-thread target via win32u -> WM_GETMINMAXINFO -> 0x0342 notify.
    unsigned mmi_before = g_mmi_count;
    unsigned notify_before = g_notify_count;
    SetLastError(0x29800001u);
    CHECK(pNtUserGetWindowTrackInfoAsync(wctx.target) == TRUE);
    CHECK(GetLastError() == 0x29800001u);
    CHECK(run_worker_op(&wctx, OP_PUMP, 0, 0, pPeekMessageW));

    CHECK(g_mmi_count == mmi_before + 1u);
    CHECK(g_notify_count == notify_before + 1u);
    CHECK(g_notify_hwnd == wctx.target);
    CHECK(g_notify_type == 1u);
    CHECK(g_notify_min_x == 250 && g_notify_min_y == 170);
    CHECK(g_notify_max_x == 910 && g_notify_max_y == 670);
    CHECK(g_notify_dpi >= 96u);

    // WS_EX_APPWINDOW override via user32!#2581 with updated WM_GETMINMAXINFO values.
    g_mmi_min_x = 195;
    g_mmi_min_y = 135;
    g_mmi_max_x = 755;
    g_mmi_max_y = 535;
    SetLastError(0x29800002u);
    CHECK(pOrdGetWindowTrackInfoAsync(wctx.app_tool) == TRUE);
    CHECK(GetLastError() == 0x29800002u);
    CHECK(run_worker_op(&wctx, OP_PUMP, 0, 0, pPeekMessageW));

    CHECK(g_notify_count == notify_before + 2u);
    CHECK(g_notify_hwnd == wctx.app_tool);
    CHECK(g_notify_min_x == 195 && g_notify_min_y == 135);
    CHECK(g_notify_max_x == 755 && g_notify_max_y == 535);

    // Same-HWND callout re-registration bumps callout_generation and suppresses queued work.
    unsigned n_before_gen = g_notify_count;
    CHECK(pNtUserGetWindowTrackInfoAsync(wctx.target) == TRUE);
    CHECK(pNtUserRegisterWindowArrangementCallout(callout, FALSE) == TRUE);
    CHECK(pNtUserRegisterWindowArrangementCallout(callout, TRUE) == TRUE);
    CHECK(pNtUserEnableShellWindowManagementBehavior(0x40u, 0x40u) == TRUE);
    CHECK(run_worker_op(&wctx, OP_PUMP, 0, 0, pPeekMessageW));
    CHECK(g_notify_count == n_before_gen);

    // Revoking IAM before target thread pumps suppresses queued async work.
    unsigned n_before_revoke = g_notify_count;
    CHECK(pNtUserGetWindowTrackInfoAsync(wctx.target) == TRUE);
    CHECK(pNtUserEnableIAMAccess(&iam_key, FALSE) == TRUE);
    CHECK(run_worker_op(&wctx, OP_PUMP, 0, 0, pPeekMessageW));
    CHECK(g_notify_count == n_before_revoke);
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);

    // Callback revalidation: self-destroy inside WM_GETMINMAXINFO suppresses stale notify.
    g_mmi_destroy_self = 1;
    unsigned n_before_suic = g_notify_count;
    CHECK(pNtUserGetWindowTrackInfoAsync(wctx.suicide) == TRUE);
    CHECK(run_worker_op(&wctx, OP_PUMP, 0, 0, pPeekMessageW));
    CHECK(pIsWindow(wctx.suicide) == FALSE);
    CHECK(g_notify_count == n_before_suic);

    // ---- Part 3: NtUserRegisterForCustomDockTargets / user32!RegisterForCustomDockTargets ----
    // With IAM: invalid HWND -> ERROR_INVALID_PARAMETER (87).
    SetLastError(0u);
    CHECK(pNtUserRegisterForCustomDockTargets(NULL) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0u);
    CHECK(pRegisterForCustomDockTargets((HWND)(uintptr_t)0xCAFE1234u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // No active move drag -> ERROR_INVALID_STATE (5023).
    SetLastError(0u);
    CHECK(pNtUserRegisterForCustomDockTargets(dock1) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    // Same-thread mouse move drag -> ERROR_INVALID_STATE (5023).
    RECT sr;
    CHECK(pGetWindowRect(same_win, &sr) == TRUE);
    pSendMessageW(same_win, WM_NCLBUTTONDOWN, HTCAPTION, make_xy(sr.left + 40, sr.top + 8));
    SetLastError(0u);
    CHECK(pNtUserRegisterForCustomDockTargets(dock1) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);
    pSendMessageW(same_win, WM_KEYDOWN, VK_ESCAPE, 1);

    // Resize, keyboard move, and non-arrangeable window moves -> ERROR_INVALID_STATE (5023).
    int non_move_ops[3] = { OP_START_RESIZE, OP_START_KB_MOVE, OP_START_FIXED_MOVE };
    for (int i = 0; i < 3; ++i) {
        CHECK(run_worker_op(&wctx, non_move_ops[i], 0, 0, pPeekMessageW));
        SetLastError(0u);
        CHECK(pRegisterForCustomDockTargets(dock1) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_STATE);
        CHECK(run_worker_op(&wctx, OP_CANCEL, 0, 0, pPeekMessageW));
    }

    HMONITOR hmon = pMonitorFromWindow(wctx.target, MONITOR_DEFAULTTONEAREST);
    MONITORINFO mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = sizeof(mi);
    CHECK(pGetMonitorInfoW(hmon, &mi) == TRUE);
    RECT work = mi.rcWork;
    RECT mon  = mi.rcMonitor;
    LONG work_w = work.right - work.left;
    LONG work_h = work.bottom - work.top;
    CHECK(work_w >= 640 && work_h >= 400);

    // Part 2 configured mmi_wndproc with ptMaxTrackSize=(755, 535); raise the
    // track ceiling above the monitor work area before starting Part 3's
    // un-clamped full-height custom dock snap drag.
    LONG full_max_x = (work_w > 1000 ? work_w : 1000) + 256;
    LONG full_max_y = (work_h > 1000 ? work_h : 1000) + 256;
    g_mmi_min_x = 120;
    g_mmi_min_y = 120;
    g_mmi_max_x = full_max_x;
    g_mmi_max_y = full_max_y;

    // Start genuine cross-thread mouse caption move drag on arrangeable foreground window.
    CHECK(run_worker_op(&wctx, OP_START_MOUSE_MOVE, 0, 0, pPeekMessageW));

    // Reject non-message-only, desktop, wrong-thread, and DPI-unaware windows (5023).
    HWND bad_dock[4] = { shell, desktop, wctx.other_msg, dock_unaware };
    for (int i = 0; i < 4; ++i) {
        SetLastError(0u);
        CHECK(pNtUserRegisterForCustomDockTargets(bad_dock[i]) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_STATE);
    }

    // Genuine registration succeeds preserving LastError; same-HWND re-reg succeeds; distinct fails.
    SetLastError(0x29810001u);
    CHECK(pNtUserRegisterForCustomDockTargets(dock1) == TRUE);
    CHECK(GetLastError() == 0x29810001u);

    SetLastError(0x29810002u);
    CHECK(pRegisterForCustomDockTargets(dock1) == TRUE);
    CHECK(GetLastError() == 0x29810002u);

    SetLastError(0u);
    CHECK(pRegisterForCustomDockTargets(dock2) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    int custom_w = (int)(work_w / 2 - 20);
    if (custom_w > 360) custom_w = 360;
    if (custom_w < 200) custom_w = 200;
    int mid_x = work.left + 260;
    int mid_y = (work.top + work.bottom) / 2;

    RECT left_custom = { work.left, work.top, work.left + custom_w, work.bottom };
    RECT center_custom = { work.left + 120, work.top, work.left + 120 + custom_w, work.bottom };

    g_dock_out_result = 1u;
    g_dock_out_rect = left_custom;
    g_dock_use_hit = 1;
    g_dock_hit_rect.left   = mid_x - 20;
    g_dock_hit_rect.top    = mid_y - 20;
    g_dock_hit_rect.right  = mid_x + 20;
    g_dock_hit_rect.bottom = mid_y + 20;

    // Move to interior point -> invokes WM_SHELLWINDOWMANAGEMENTCALLOUT (0x0341).
    CHECK(run_worker_op(&wctx, OP_MOVE_TO, mid_x, mid_y, pPeekMessageW));
    CHECK(g_dock_callout_count == 1u);
    CHECK(g_dock_last_hwnd == wctx.target);
    CHECK(g_dock_last_type == 0u);
    CHECK(g_dock_last_x == mid_x && g_dock_last_y == mid_y);

    // Move inside hit rect -> suppressed (no redundant callout).
    CHECK(run_worker_op(&wctx, OP_MOVE_TO, mid_x + 5, mid_y + 5, pPeekMessageW));
    CHECK(g_dock_callout_count == 1u);

    // Move outside hit rect -> re-queries callout with center-column custom rect (overlap 0xa).
    g_dock_out_rect = center_custom;
    g_dock_use_hit = 0;
    CHECK(run_worker_op(&wctx, OP_MOVE_TO, mid_x + 60, mid_y, pPeekMessageW));
    CHECK(g_dock_callout_count == 2u);

    // Drop at interior point -> snaps target to shell-provided center_custom rect.
    CHECK(run_worker_op(&wctx, OP_DROP_AT, mid_x + 60, mid_y, pPeekMessageW));

    RECT final_rc;
    CHECK(pGetWindowRect(wctx.target, &final_rc) == TRUE);
    CHECK(rect_eq(&final_rc, &center_custom));
    CHECK(pIsWindowArranged(wctx.target) == TRUE);

    // Post-drop: drag ended -> registration fails ERROR_INVALID_STATE.
    SetLastError(0u);
    CHECK(pNtUserRegisterForCustomDockTargets(dock1) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    // Verify TransformShellProvidedRectangle clamps full-height custom dock rects
    // to WM_GETMINMAXINFO ptMaxTrackSize.y anchored on the overlapping top edge.
    LONG clamp_max_y = work_h - 120;
    if (clamp_max_y > 535) clamp_max_y = 535;
    g_mmi_max_y = clamp_max_y;
    CHECK(run_worker_op(&wctx, OP_START_MOUSE_MOVE, 0, 0, pPeekMessageW));
    CHECK(pNtUserRegisterForCustomDockTargets(dock1) == TRUE);
    g_dock_out_rect = center_custom;
    g_dock_use_hit = 0;
    CHECK(run_worker_op(&wctx, OP_MOVE_TO, mid_x, mid_y, pPeekMessageW));
    CHECK(g_dock_callout_count == 3u);
    CHECK(run_worker_op(&wctx, OP_DROP_AT, mid_x, mid_y, pPeekMessageW));
    RECT clamped_expected = {
        center_custom.left,
        center_custom.top,
        center_custom.right,
        center_custom.top + clamp_max_y
    };
    CHECK(pGetWindowRect(wctx.target, &final_rc) == TRUE);
    CHECK(rect_eq(&final_rc, &clamped_expected));
    CHECK(pIsWindowArranged(wctx.target) == TRUE);
    g_mmi_max_y = full_max_y;

    // Overflowing out_rect rejected cleanly without snapping on drop.
    CHECK(run_worker_op(&wctx, OP_START_MOUSE_MOVE, 0, 0, pPeekMessageW));
    CHECK(pNtUserRegisterForCustomDockTargets(dock1) == TRUE);
    g_dock_out_rect.left   = INT32_MIN;
    g_dock_out_rect.top    = work.top;
    g_dock_out_rect.right  = work.left + custom_w;
    g_dock_out_rect.bottom = work.bottom;
    g_dock_use_hit = 0;
    CHECK(run_worker_op(&wctx, OP_MOVE_TO, mid_x, mid_y, pPeekMessageW));
    CHECK(g_dock_callout_count == 4u);
    CHECK(run_worker_op(&wctx, OP_DROP_AT, mid_x, mid_y, pPeekMessageW));
    CHECK(pIsWindowArranged(wctx.target) == FALSE);

    // Destroying dock1 AFTER preview_rect is recorded prevents stale drop snap.
    CHECK(run_worker_op(&wctx, OP_START_MOUSE_MOVE, 0, 0, pPeekMessageW));
    CHECK(pNtUserRegisterForCustomDockTargets(dock1) == TRUE);
    g_dock_out_rect = left_custom;
    CHECK(run_worker_op(&wctx, OP_MOVE_TO, mid_x + 20, mid_y, pPeekMessageW));
    CHECK(g_dock_callout_count == 5u);
    CHECK(pDestroyWindow(dock1) == TRUE);
    CHECK(run_worker_op(&wctx, OP_DROP_AT, mid_x + 20, mid_y, pPeekMessageW));
    CHECK(pIsWindowArranged(wctx.target) == FALSE);

    // Revoking IAM after valid preview_rect suppresses drop snap.
    CHECK(run_worker_op(&wctx, OP_START_MOUSE_MOVE, 0, 0, pPeekMessageW));
    CHECK(pNtUserRegisterForCustomDockTargets(dock2) == TRUE);
    CHECK(run_worker_op(&wctx, OP_MOVE_TO, mid_x + 40, mid_y, pPeekMessageW));
    CHECK(g_dock_callout_count == 6u);
    CHECK(pNtUserEnableIAMAccess(&iam_key, FALSE) == TRUE);
    CHECK(run_worker_op(&wctx, OP_DROP_AT, mid_x + 40, mid_y, pPeekMessageW));
    CHECK(pIsWindowArranged(wctx.target) == FALSE);
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);

    // Changing global callout generation mid-drag invalidates preview_rect on drop.
    CHECK(run_worker_op(&wctx, OP_START_MOUSE_MOVE, 0, 0, pPeekMessageW));
    CHECK(pNtUserRegisterForCustomDockTargets(dock2) == TRUE);
    CHECK(run_worker_op(&wctx, OP_MOVE_TO, mid_x + 60, mid_y, pPeekMessageW));
    CHECK(g_dock_callout_count == 7u);
    CHECK(pNtUserRegisterWindowArrangementCallout(callout, FALSE) == TRUE);
    CHECK(pNtUserRegisterWindowArrangementCallout(callout, TRUE) == TRUE);
    CHECK(run_worker_op(&wctx, OP_DROP_AT, mid_x + 60, mid_y, pPeekMessageW));
    CHECK(pIsWindowArranged(wctx.target) == FALSE);

    // Destroying dock2 mid-drag permits dock3, and edge transition emits ResetArrangement.
    CHECK(run_worker_op(&wctx, OP_START_MOUSE_MOVE, 0, 0, pPeekMessageW));
    CHECK(pNtUserRegisterForCustomDockTargets(dock2) == TRUE);
    CHECK(pDestroyWindow(dock2) == TRUE);
    CHECK(pRegisterForCustomDockTargets(dock3) == TRUE);

    g_dock_out_rect = left_custom;
    g_dock_use_hit = 0;
    CHECK(run_worker_op(&wctx, OP_MOVE_TO, mid_x + 10, mid_y, pPeekMessageW));
    CHECK(g_dock_callout_count == 8u);

    CHECK(run_worker_op(&wctx, OP_MOVE_TO, mon.left, mid_y, pPeekMessageW));
    CHECK(g_dock_reset_count == 1u);

    CHECK(run_worker_op(&wctx, OP_CANCEL, 0, 0, pPeekMessageW));

    // Teardown.
    CHECK(run_worker_op(&wctx, OP_QUIT, 0, 0, pPeekMessageW));
    CHECK(wait_with_sent(hthr, pPeekMessageW));
    DWORD exit_code = 1u;
    CHECK(GetExitCodeThread(hthr, &exit_code) == TRUE && exit_code == 0u);
    CHECK(CloseHandle(hthr) == TRUE);
    CHECK(CloseHandle(wctx.ev_ready) == TRUE);
    CHECK(CloseHandle(wctx.ev_cmd) == TRUE);
    CHECK(CloseHandle(wctx.ev_done) == TRUE);

    CHECK(pDestroyWindow(same_win) == TRUE);
    CHECK(pDestroyWindow(dock_unaware) == TRUE);
    CHECK(pDestroyWindow(dock3) == TRUE);
    CHECK(pDestroyWindow(callout) == TRUE);
    CHECK(pDestroyWindow(shell) == TRUE);
    pSetThreadDpiAwarenessContext(saved_dpi);

    CHECK(pUnregisterClassW(kDockCls, hinst) == TRUE);
    CHECK(pUnregisterClassW(kCalloutCls, hinst) == TRUE);
    CHECK(pUnregisterClassW(kMmiCls, hinst) == TRUE);
    CHECK(pUnregisterClassW(kPlainCls, hinst) == TRUE);
    CHECK(FreeLibrary(u32) == TRUE);
    CHECK(FreeLibrary(w32u) == TRUE);

    puts("PASS zero_async298");
    return 0;
}
