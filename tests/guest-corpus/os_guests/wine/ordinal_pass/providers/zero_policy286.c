// Verified Win64 dynamic guest test for per-window Shell Window Management
// behavior syscall (win32u/policy286.rs + user32 #2804):
//   - win32u!NtUserEnableWindowShellWindowManagementBehavior
//   - user32!EnableWindowShellWindowManagementBehavior (named + ordinal #2804)
//
// Retail Win64 evidence:
// - Windows 11 10.0.26100.863 / 10.0.26100.7019 / 10.0.28000.1761 win32kfull.sys:
//   - NtUserEnableWindowShellWindowManagementBehavior (0x29e540 / 0x295d40 / 0x2af840):
//     ValidateHwnd (1400) -> ShellWindowManagement::GetThread() == gptiCurrent ||
//     IAMThreadAccessGranted (5) -> effective = mask & 0x7,
//     tagWND+0x180/+0x184 = (old & ~effective) | (effective & flags), TRUE preserving LastError.
//   - DelegateMoveSizeToShell (0x2bb004; 28000.1761 0x2ceaed) called from xxxSysCommand
//     (0x2bb85f / 0x2bb89c): bit 0x2 intercepts mouse SC_MOVE (cmd=9), bit 0x4 intercepts
//     mouse SC_SIZE|1..=8 (cmd=1..=8), posting WM_LBUTTONUP (0x202, wParam=0) via
//     PostButtonUpToWindowForIntercept (0x2bb1e0) and skipping xxxMoveSize. Bare keyboard
//     SC_MOVE (0xF010, cmd=10) and SC_SIZE (0xF000, cmd=0) are NOT intercepted.
// - Windows 11 10.0.26100.712 / 10.0.28000.1516 user32.dll:
//   - EnableWindowShellWindowManagementBehavior (ordinal #2804, 0x73680 / 0x74930):
//     direct jmp [__imp_NtUserEnableWindowShellWindowManagementBehavior].
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef HWND_MESSAGE
#define HWND_MESSAGE ((HWND)(intptr_t)-3)
#endif
#ifndef HWND_BROADCAST
#define HWND_BROADCAST ((HWND)(uintptr_t)0xFFFFu)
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
#ifndef WM_ENTERSIZEMOVE
#define WM_ENTERSIZEMOVE 0x0231u
#endif
#ifndef WM_EXITSIZEMOVE
#define WM_EXITSIZEMOVE 0x0232u
#endif
#ifndef SC_SIZE
#define SC_SIZE 0xF000u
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
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
#endif
#ifndef GUI_INMOVESIZE
#define GUI_INMOVESIZE 0x0002u
#endif
#ifndef VK_ESCAPE
#define VK_ESCAPE 0x1Bu
#endif
#ifndef VK_RIGHT
#define VK_RIGHT 0x27u
#endif

typedef BOOL    (WINAPI *PFN_NtUserSetShellWindowEx)(HWND, HWND);
typedef BOOL    (WINAPI *PFN_NtUserAcquireIAMKey)(uint64_t *);
typedef BOOL    (WINAPI *PFN_NtUserEnableIAMAccess)(const uint64_t *, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserRegisterWindowArrangementCallout)(HWND, BOOL);
typedef BOOL    (WINAPI *PFN_EnableWindowSwmBehavior)(HWND, ULONG, ULONG);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *PFN_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef HWND    (WINAPI *PFN_GetCapture)(void);
typedef BOOL    (WINAPI *PFN_GetGUIThreadInfo)(DWORD, PGUITHREADINFO);
typedef BOOL    (WINAPI *PFN_GetWindowRect)(HWND, LPRECT);
typedef BOOL    (WINAPI *PFN_ScreenToClient)(HWND, LPPOINT);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef void *  (WINAPI *PFN_SetThreadDpiAwarenessContext)(void *);

static PFN_EnableWindowSwmBehavior g_user_swm_behavior = NULL;
static PFN_DefWindowProcW          g_def_wnd_proc = NULL;
static PFN_SendMessageW            g_send_msg = NULL;
static PFN_PeekMessageW            g_peek_msg = NULL;
static PFN_GetCapture              g_get_capture = NULL;
static PFN_GetGUIThreadInfo        g_get_gui_info = NULL;
static PFN_GetWindowRect           g_get_win_rect = NULL;
static PFN_ScreenToClient          g_screen_to_client = NULL;

static volatile unsigned           g_enter_count = 0;
static volatile unsigned           g_exit_count = 0;
static volatile unsigned           g_reent_seen = 0;
static volatile unsigned           g_reent_ok = 0;

static LPARAM make_xy(int x, int y) {
    return (LPARAM)(((uint32_t)(uint16_t)(int16_t)x) | (((uint32_t)(uint16_t)(int16_t)y) << 16));
}

static LRESULT CALLBACK track_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_ENTERSIZEMOVE) {
        g_enter_count++;
    } else if (msg == WM_EXITSIZEMOVE) {
        g_exit_count++;
    }
    return g_def_wnd_proc(hwnd, msg, wp, lp);
}

static LRESULT CALLBACK reent_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    unsigned bit = 0;
    if (msg == WM_NCCREATE) {
        bit = 1u << 0;
    } else if (msg == WM_CREATE) {
        bit = 1u << 1;
    } else if (msg == WM_DESTROY) {
        bit = 1u << 2;
    } else if (msg == WM_NCDESTROY) {
        bit = 1u << 3;
    }
    if (bit != 0u && g_user_swm_behavior != NULL) {
        g_reent_seen |= bit;
        DWORD sentinel = 0x28650000u | bit;
        SetLastError(sentinel);
        if (g_user_swm_behavior(hwnd, 0x6u, 0x6u) == TRUE && GetLastError() == sentinel) {
            g_reent_ok |= bit;
        }
    }
    return g_def_wnd_proc(hwnd, msg, wp, lp);
}

static int gui_in_move_size(void) {
    GUITHREADINFO gti;
    memset(&gti, 0, sizeof(gti));
    gti.cbSize = sizeof(gti);
    if (!g_get_gui_info(GetCurrentThreadId(), &gti)) exit(1);
    return (gti.flags & GUI_INMOVESIZE) != 0;
}

static unsigned drain_lbuttonup(HWND hwnd) {
    unsigned count = 0;
    MSG msg;
    while (g_peek_msg(&msg, hwnd, WM_LBUTTONUP, WM_LBUTTONUP, PM_REMOVE) != FALSE) {
        if (msg.message != WM_LBUTTONUP || msg.wParam != 0) exit(1);
        count++;
    }
    return count;
}

static LPARAM client_xy(HWND hwnd, int sx, int sy) {
    POINT pt;
    pt.x = sx;
    pt.y = sy;
    if (!g_screen_to_client(hwnd, &pt)) exit(1);
    return make_xy(pt.x, pt.y);
}

static int verify_caption_move(HWND hwnd, int expect_entered) {
    (void)drain_lbuttonup(hwnd);
    RECT before;
    CHECK(g_get_win_rect(hwnd, &before) == TRUE);
    unsigned enter_before = g_enter_count;
    unsigned exit_before = g_exit_count;
    int cx = before.left + 40;
    int cy = before.top + 8;

    g_send_msg(hwnd, WM_NCLBUTTONDOWN, (WPARAM)HTCAPTION, make_xy(cx, cy));
    if (expect_entered) {
        CHECK(g_get_capture() == hwnd);
        CHECK(gui_in_move_size());
        CHECK(g_enter_count == enter_before + 1u);

        g_send_msg(hwnd, WM_MOUSEMOVE, 1, client_xy(hwnd, cx + 24, cy + 12));
        RECT moved;
        CHECK(g_get_win_rect(hwnd, &moved) == TRUE);
        CHECK(moved.left == before.left + 24 && moved.top == before.top + 12);

        g_send_msg(hwnd, WM_KEYDOWN, (WPARAM)VK_ESCAPE, 1);
        RECT after;
        CHECK(g_get_win_rect(hwnd, &after) == TRUE);
        CHECK(after.left == before.left && after.top == before.top);
        CHECK(g_exit_count == exit_before + 1u);
        CHECK(g_get_capture() == NULL);
        CHECK(!gui_in_move_size());
        CHECK(drain_lbuttonup(hwnd) == 0u);
    } else {
        CHECK(g_get_capture() == NULL);
        CHECK(!gui_in_move_size());
        CHECK(g_enter_count == enter_before);
        CHECK(g_exit_count == exit_before);

        g_send_msg(hwnd, WM_MOUSEMOVE, 1, client_xy(hwnd, cx + 24, cy + 12));
        RECT after;
        CHECK(g_get_win_rect(hwnd, &after) == TRUE);
        CHECK(after.left == before.left && after.top == before.top);
        CHECK(drain_lbuttonup(hwnd) == 1u);
    }
    return 0;
}

static int verify_border_resize(HWND hwnd, int expect_entered) {
    (void)drain_lbuttonup(hwnd);
    RECT before;
    CHECK(g_get_win_rect(hwnd, &before) == TRUE);
    unsigned enter_before = g_enter_count;
    unsigned exit_before = g_exit_count;
    int rx = before.right - 1;
    int ry = (before.top + before.bottom) / 2;

    g_send_msg(hwnd, WM_NCLBUTTONDOWN, (WPARAM)HTRIGHT, make_xy(rx, ry));
    if (expect_entered) {
        CHECK(g_get_capture() == hwnd);
        CHECK(gui_in_move_size());
        CHECK(g_enter_count == enter_before + 1u);

        g_send_msg(hwnd, WM_MOUSEMOVE, 1, client_xy(hwnd, rx + 20, ry));
        RECT resized;
        CHECK(g_get_win_rect(hwnd, &resized) == TRUE);
        CHECK(resized.right == before.right + 20);

        g_send_msg(hwnd, WM_KEYDOWN, (WPARAM)VK_ESCAPE, 1);
        RECT after;
        CHECK(g_get_win_rect(hwnd, &after) == TRUE);
        CHECK(after.right == before.right && after.bottom == before.bottom);
        CHECK(g_exit_count == exit_before + 1u);
        CHECK(g_get_capture() == NULL);
        CHECK(!gui_in_move_size());
        CHECK(drain_lbuttonup(hwnd) == 0u);
    } else {
        CHECK(g_get_capture() == NULL);
        CHECK(!gui_in_move_size());
        CHECK(g_enter_count == enter_before);
        CHECK(g_exit_count == exit_before);

        g_send_msg(hwnd, WM_MOUSEMOVE, 1, client_xy(hwnd, rx + 20, ry));
        RECT after;
        CHECK(g_get_win_rect(hwnd, &after) == TRUE);
        CHECK(after.right == before.right && after.bottom == before.bottom);
        CHECK(drain_lbuttonup(hwnd) == 1u);
    }
    return 0;
}

typedef struct {
    PFN_NtUserEnableIAMAccess   fn_enable_iam;
    PFN_EnableWindowSwmBehavior fn_win_swm_u32;
    uint64_t                    iam_key;
    HWND                        target_hwnd;
    volatile int                failed;
} PolicyWorkerCtx;

static DWORD WINAPI policy_worker(LPVOID param) {
    PolicyWorkerCtx *ctx = (PolicyWorkerCtx *)param;
    ctx->failed = 0;

    // Without IAM access, fails ERROR_ACCESS_DENIED.
    SetLastError(0);
    if (ctx->fn_win_swm_u32(ctx->target_hwnd, 0x2u, 0x2u) != FALSE
        || GetLastError() != ERROR_ACCESS_DENIED) {
        ctx->failed = 1;
        return 1;
    }

    // With IAM thread access, succeeds and preserves LastError.
    if (ctx->fn_enable_iam(&ctx->iam_key, TRUE) != TRUE) {
        ctx->failed = 2;
        return 2;
    }
    SetLastError(0x28670002u);
    if (ctx->fn_win_swm_u32(ctx->target_hwnd, 0x2u, 0x2u) != TRUE
        || GetLastError() != 0x28670002u) {
        ctx->failed = 3;
    }
    if (ctx->fn_enable_iam(&ctx->iam_key, FALSE) != TRUE) {
        ctx->failed = 4;
    }
    return (DWORD)ctx->failed;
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
    BIND(w32u, NtUserEnableWindowShellWindowManagementBehavior, PFN_EnableWindowSwmBehavior);

    PFN_EnableWindowSwmBehavior pUserEnableWindowSwmByName =
        (PFN_EnableWindowSwmBehavior)(void *)GetProcAddress(
            u32, "EnableWindowShellWindowManagementBehavior");
    PFN_EnableWindowSwmBehavior pUserEnableWindowSwmByOrd =
        (PFN_EnableWindowSwmBehavior)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2804));
    CHECK(pUserEnableWindowSwmByName != NULL);
    CHECK(pUserEnableWindowSwmByOrd == pUserEnableWindowSwmByName);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, SendMessageW, PFN_SendMessageW);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, GetCapture, PFN_GetCapture);
    BIND(u32, GetGUIThreadInfo, PFN_GetGUIThreadInfo);
    BIND(u32, GetWindowRect, PFN_GetWindowRect);
    BIND(u32, ScreenToClient, PFN_ScreenToClient);
    BIND(u32, GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(u32, SetThreadDpiAwarenessContext, PFN_SetThreadDpiAwarenessContext);

    g_user_swm_behavior = pUserEnableWindowSwmByName;
    g_def_wnd_proc      = pDefWindowProcW;
    g_send_msg          = pSendMessageW;
    g_peek_msg          = pPeekMessageW;
    g_get_capture       = pGetCapture;
    g_get_gui_info      = pGetGUIThreadInfo;
    g_get_win_rect      = pGetWindowRect;
    g_screen_to_client  = pScreenToClient;

    static const wchar_t kPlainClass[] = L"ZeroPolicy286PlainCls";
    static const wchar_t kTrackClass[] = L"ZeroPolicy286TrackCls";
    static const wchar_t kReentClass[] = L"ZeroPolicy286ReentCls";
    HINSTANCE hinst = GetModuleHandleW(NULL);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.lpfnWndProc   = pDefWindowProcW;
    wc.hInstance     = hinst;
    wc.lpszClassName = kPlainClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    wc.lpfnWndProc   = track_wndproc;
    wc.lpszClassName = kTrackClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    wc.lpfnWndProc   = reent_wndproc;
    wc.lpszClassName = kReentClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    void *saved_dpi = pSetThreadDpiAwarenessContext((void *)(intptr_t)-4); // PerMonitorV2

    DWORD child_style = WS_CHILD | WS_VISIBLE | WS_CAPTION | WS_THICKFRAME;
    HWND shell   = pCreateWindowExW(0, kPlainClass, L"shell", WS_POPUP, 0, 0, 32, 32, NULL, NULL, hinst, NULL);
    HWND callout = pCreateWindowExW(0, kPlainClass, L"callout", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    HWND root    = pCreateWindowExW(0, kPlainClass, L"root", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 10, 10, 640, 480, NULL, NULL, hinst, NULL);
    HWND win1    = pCreateWindowExW(0, kTrackClass, L"win1", child_style, 20, 20, 220, 140, root, NULL, hinst, NULL);
    HWND win2    = pCreateWindowExW(0, kTrackClass, L"win2", child_style, 260, 20, 220, 140, root, NULL, hinst, NULL);
    HWND desktop = pGetDesktopWindow();
    CHECK(shell && callout && root && win1 && win2 && desktop);

    // 1. ValidateHwnd runs BEFORE privilege checks on both win32u and user32 #2804.
    HWND bad_hwnds[4] = {
        NULL,
        (HWND)(uintptr_t)0x00098760u,
        HWND_MESSAGE,
        HWND_BROADCAST,
    };
    for (int i = 0; i < 4; ++i) {
        SetLastError(0);
        CHECK(pNtUserEnableWindowShellWindowManagementBehavior(bad_hwnds[i], 0x6u, 0x2u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        SetLastError(0);
        CHECK(pUserEnableWindowSwmByName(bad_hwnds[i], 0x6u, 0x2u) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    }

    // 2. Pre-shell/pre-IAM privilege gates fail closed with ERROR_ACCESS_DENIED.
    SetLastError(0);
    CHECK(pNtUserEnableWindowShellWindowManagementBehavior(win1, 0x2u, 0x2u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0);
    CHECK(pUserEnableWindowSwmByOrd(desktop, 0x2u, 0x2u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Baseline: mouse caption move and border resize both enter drag normally.
    CHECK(!verify_caption_move(win1, 1));
    CHECK(!verify_border_resize(win1, 1));

    // 3. Establish genuine guest shell + IAM thread access (BEFORE callout registration).
    CHECK(pNtUserSetShellWindowEx(shell, shell) == TRUE);
    uint64_t iam_key = 0;
    CHECK(pNtUserAcquireIAMKey(&iam_key) == TRUE);
    CHECK(iam_key != 0);
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);

    // Unsupported bit 0x1 fails ERROR_NOT_SUPPORTED without disrupting drag.
    SetLastError(0);
    CHECK(pNtUserEnableWindowShellWindowManagementBehavior(win1, 0x1u, 0x1u) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    SetLastError(0);
    CHECK(pUserEnableWindowSwmByOrd(win1, 0x7u, 0x7u) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!verify_caption_move(win1, 1));

    // 4. Privilege Path A: enable bit 0x2 (delegate mouse SC_MOVE) via win32u.
    SetLastError(0x28610001u);
    CHECK(pNtUserEnableWindowShellWindowManagementBehavior(win1, 0x2u, 0x2u) == TRUE);
    CHECK(GetLastError() == 0x28610001u);
    CHECK(!verify_caption_move(win1, 0));
    CHECK(!verify_border_resize(win1, 1));
    CHECK(!verify_caption_move(win2, 1));

    // Bare keyboard SC_MOVE (0xF010, retail cmd=10) is NOT intercepted.
    RECT kb_before;
    CHECK(pGetWindowRect(win1, &kb_before) == TRUE);
    unsigned kb_enter_before = g_enter_count;
    pSendMessageW(win1, WM_SYSCOMMAND, (WPARAM)SC_MOVE, 0);
    CHECK(pGetCapture() == win1);
    CHECK(gui_in_move_size());
    CHECK(g_enter_count == kb_enter_before + 1u);
    pSendMessageW(win1, WM_KEYDOWN, (WPARAM)VK_RIGHT, 1);
    RECT kb_moved;
    CHECK(pGetWindowRect(win1, &kb_moved) == TRUE);
    CHECK(kb_moved.left == kb_before.left + 8);
    pSendMessageW(win1, WM_KEYDOWN, (WPARAM)VK_ESCAPE, 1);
    CHECK(pGetCapture() == NULL);

    // Enable bit 0x4 (delegate mouse SC_SIZE) via user32 #2804 preserving bit 0x2.
    SetLastError(0x28610002u);
    CHECK(pUserEnableWindowSwmByOrd(win1, 0x4u, 0x4u) == TRUE);
    CHECK(GetLastError() == 0x28610002u);
    CHECK(!verify_caption_move(win1, 0));
    CHECK(!verify_border_resize(win1, 0));

    // Bare keyboard SC_SIZE (0xF000, retail cmd=0) is NOT intercepted.
    pSendMessageW(win1, WM_SYSCOMMAND, (WPARAM)SC_SIZE, 0);
    CHECK(pGetCapture() == win1);
    CHECK(gui_in_move_size());
    pSendMessageW(win1, WM_KEYDOWN, (WPARAM)VK_ESCAPE, 1);
    CHECK(pGetCapture() == NULL);

    // High bits outside 0x7 are silently ignored without altering 0x2|0x4.
    SetLastError(0x28610003u);
    CHECK(pUserEnableWindowSwmByName(win1, 0xFFFFFFF8u, 0xFFFFFFFFu) == TRUE);
    CHECK(GetLastError() == 0x28610003u);
    CHECK(!verify_caption_move(win1, 0));
    CHECK(!verify_border_resize(win1, 0));

    // Clearing ONLY bit 0x2 restores caption move while keeping resize intercepted.
    SetLastError(0x28610004u);
    CHECK(pUserEnableWindowSwmByName(win1, 0x2u, 0x0u) == TRUE);
    CHECK(GetLastError() == 0x28610004u);
    CHECK(!verify_caption_move(win1, 1));
    CHECK(!verify_border_resize(win1, 0));

    // Clear all bits on win1 -> resize restored too.
    CHECK(pNtUserEnableWindowShellWindowManagementBehavior(win1, 0x7u, 0x0u) == TRUE);
    CHECK(!verify_border_resize(win1, 1));

    // 5. Cross-thread worker: non-IAM rejected, IAM-enabled worker sets bit 0x2 on win2.
    PolicyWorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.fn_enable_iam  = pNtUserEnableIAMAccess;
    wctx.fn_win_swm_u32 = pUserEnableWindowSwmByName;
    wctx.iam_key        = iam_key;
    wctx.target_hwnd    = win2;
    HANDLE th = CreateThread(NULL, 0, policy_worker, &wctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 10000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0);
    CHECK(CloseHandle(th));
    CHECK(!verify_caption_move(win2, 0));

    // 6. Privilege Path B (ShellWindowManagement::GetThread()):
    //    register callout, revoke IAM access on owner thread; syscall still succeeds
    //    and clears bit 0x2 on win2, restoring caption move.
    CHECK(pNtUserRegisterWindowArrangementCallout(callout, TRUE) == TRUE);
    CHECK(pNtUserEnableIAMAccess(&iam_key, FALSE) == TRUE);

    SetLastError(0x28660001u);
    CHECK(pUserEnableWindowSwmByOrd(win2, 0x2u, 0x0u) == TRUE);
    CHECK(GetLastError() == 0x28660001u);
    CHECK(!verify_caption_move(win2, 1));

    // 7. Reentrant WM_NCCREATE / WM_CREATE / WM_DESTROY / WM_NCDESTROY via user32 export.
    HWND reent_win = pCreateWindowExW(
        0, kReentClass, L"reent", child_style, 20, 180, 200, 120, root, NULL, hinst, NULL);
    CHECK(reent_win != NULL);
    verify_caption_move(reent_win, 0);
    verify_border_resize(reent_win, 0);
    CHECK(pDestroyWindow(reent_win) == TRUE);
    CHECK((g_reent_seen & 0xFu) == 0xFu);
    CHECK((g_reent_ok & 0xFu) == 0xFu);
    SetLastError(0);
    CHECK(pUserEnableWindowSwmByName(reent_win, 0x6u, 0x2u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // 8. Destroying callout while IAM is revoked drops Path B access.
    CHECK(pDestroyWindow(callout) == TRUE);
    SetLastError(0);
    CHECK(pUserEnableWindowSwmByName(win2, 0x2u, 0x2u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Re-enable IAM -> Path A works until shell is destroyed.
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);
    CHECK(pNtUserEnableWindowShellWindowManagementBehavior(win2, 0x2u, 0x2u) == TRUE);
    verify_caption_move(win2, 0);

    CHECK(pDestroyWindow(shell) == TRUE);
    SetLastError(0);
    CHECK(pUserEnableWindowSwmByName(win2, 0x2u, 0x0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(pDestroyWindow(win2) == TRUE);
    CHECK(pDestroyWindow(win1) == TRUE);
    CHECK(pDestroyWindow(root) == TRUE);
    pSetThreadDpiAwarenessContext(saved_dpi);
    CHECK(pUnregisterClassW(kReentClass, hinst) == TRUE);
    CHECK(pUnregisterClassW(kTrackClass, hinst) == TRUE);
    CHECK(pUnregisterClassW(kPlainClass, hinst) == TRUE);

    puts("PASS zero_policy286");
    return 0;
}
