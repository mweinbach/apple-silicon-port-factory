// Verified Win64 dynamic guest test for Shell Window Management live resize
// tracking syscall (win32u/moves294.rs + user32 ordinal #2585):
//   - win32u!NtUserUpdateWindowTrackingInfo(HWND, const SIZE *, const SIZE *) -> BOOL
//   - user32!#2585 (UpdateWindowTrackingInfo, -noname direct jmp to win32u)
//
// Retail Win64 evidence:
// - Windows 11 10.0.26100.863 win32kfull.sys (PDB AD4A432B6CF0B6268BFD5143A39F4EFA1),
//   corroborated in 10.0.22000.194 (0x202660), 10.0.26100.7019 (0x2a3140), and
//   Windows 10 10.0.19041 (0x204500):
//   - NtUserUpdateWindowTrackingInfo (0x2a9660): ValidateHwnd (1400) -> silent FALSE
//     on FNID_DESKTOP (0x29d) / FNID_MESSAGEWND (0x29f) -> IsShellParticipatesInSizing
//     (0x7e850: BehaviorEnabled(0x40) && !BehaviorEnabled(0x08) && cooperating drag,
//     ERROR_INVALID_STATE = 5023) -> shell process + IAMThreadAccessGranted (5) ->
//     SEH probe/copy of *pMaxSize / *pMinSize (fault returns FALSE preserving LastError) ->
//     cx/cy > 0 and max >= min (87) -> TransformWindowTrackInfo (0x2c5690) ->
//     UpdateSizeTrackingInfo (0x2aff0c: same monitor, max <= work area, monotonically
//     tightens ptMaxTrack/ptMinTrack, TRUE preserving LastError).
//   - xxxQueryShellForSizeCooperation (0x2aeddc) + CallShell::xxxWindowSizeStartingHandler
//     (0x2c60d8): non-keyboard single-edge resize (LEFT/RIGHT/TOP/BOTTOM) on arranged
//     window sends WM_SHELLWINDOWMANAGEMENTCALLOUT (0x0341) with 0x68-byte payload
//     (message_type = 2, hit_test = edge + 9) to spwndSwmCallout.
// - Windows 11 10.0.26100.712 (0x74840) / 10.0.28000.1516 (0x75ac0) user32.dll:
//   - #2585 (-noname): direct jmp [win32u.dll!NtUserUpdateWindowTrackingInfo].
// - Withheld: NtUserInternalStartMoveSize / user32!InternalStartMoveSize (#2686) is
//   failure-only (ERROR_INVALID_STATE) in 26100.863 and replaced by 3-arg
//   NtUserEnterMoveSizeLoop in 26100.7019/28000; NtUserRequestMoveSizeOperation (19041)
//   rejects all desktop Win32 processes (IsDesktopApp != 0 -> ERROR_ACCESS_DENIED).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress(mod, (LPCSTR)(uintptr_t)(ord)); \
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
#ifndef SC_SIZE
#define SC_SIZE 0xF000u
#endif
#ifndef HTCAPTION
#define HTCAPTION 2u
#endif
#ifndef HTRIGHT
#define HTRIGHT 11u
#endif
#ifndef HTBOTTOMRIGHT
#define HTBOTTOMRIGHT 17u
#endif
#ifndef VK_ESCAPE
#define VK_ESCAPE 0x1Bu
#endif
#ifndef VK_RIGHT
#define VK_RIGHT 0x27u
#endif
#ifndef MONITOR_DEFAULTTONEAREST
#define MONITOR_DEFAULTTONEAREST 2u
#endif
#define PAGE_STRIDE 0x4000u

typedef struct {
    HWND     hwnd;
    uint32_t message_type;
    uint32_t reserved_0c;
    RECT     rect;
    int32_t  hit_test;
    uint32_t input_flags;
    uint32_t out_flags;
    uint32_t out_participates;
    uint8_t  reserved_30[0x38];
} SWM_CALLOUT_INFO;

typedef BOOL    (WINAPI *PFN_NtUserSetShellWindowEx)(HWND, HWND);
typedef BOOL    (WINAPI *PFN_NtUserAcquireIAMKey)(uint64_t *);
typedef BOOL    (WINAPI *PFN_NtUserEnableIAMAccess)(const uint64_t *, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserRegisterWindowArrangementCallout)(HWND, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserEnableShellWindowManagementBehavior)(ULONG, ULONG);
typedef BOOL    (WINAPI *PFN_UpdateWindowTrackingInfo)(HWND, const SIZE *, const SIZE *);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *PFN_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *PFN_GetWindowRect)(HWND, LPRECT);
typedef BOOL    (WINAPI *PFN_ScreenToClient)(HWND, LPPOINT);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef BOOL    (WINAPI *PFN_IsWindowArranged)(HWND);
typedef HMONITOR (WINAPI *PFN_MonitorFromWindow)(HWND, DWORD);
typedef BOOL    (WINAPI *PFN_GetMonitorInfoW)(HMONITOR, LPMONITORINFO);
typedef void *  (WINAPI *PFN_SetThreadDpiAwarenessContext)(void *);

static PFN_DefWindowProcW   g_def_wnd_proc = NULL;
static PFN_ScreenToClient   g_screen_to_client = NULL;

static volatile unsigned    g_callout_count = 0;
static volatile HWND        g_callout_last_hwnd = NULL;
static volatile uint32_t    g_callout_last_type = 0;
static volatile int32_t     g_callout_last_hit = 0;
static volatile int         g_callout_participate = 1;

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

static LRESULT CALLBACK callout_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_SHELLWINDOWMANAGEMENTCALLOUT && lp != 0) {
        SWM_CALLOUT_INFO *info = (SWM_CALLOUT_INFO *)(uintptr_t)lp;
        g_callout_count++;
        g_callout_last_hwnd = info->hwnd;
        g_callout_last_type = info->message_type;
        g_callout_last_hit = info->hit_test;
        if (g_callout_participate) {
            info->out_flags = 1u;
            info->out_participates = 1u;
            return 1;
        }
        info->out_participates = 0u;
        return 0;
    }
    return g_def_wnd_proc(hwnd, msg, wp, lp);
}

typedef struct {
    PFN_NtUserEnableIAMAccess    fn_enable_iam;
    PFN_UpdateWindowTrackingInfo fn_update_track;
    uint64_t                     iam_key;
    HWND                         target_hwnd;
    SIZE                         max_sz;
    SIZE                         min_sz;
    volatile int                 failed;
} TrackWorkerCtx;

static DWORD WINAPI track_worker(LPVOID param) {
    TrackWorkerCtx *ctx = (TrackWorkerCtx *)param;
    ctx->failed = 0;

    // Without IAM thread access, must fail ERROR_ACCESS_DENIED (5).
    SetLastError(0);
    if (ctx->fn_update_track(ctx->target_hwnd, &ctx->max_sz, &ctx->min_sz) != FALSE
        || GetLastError() != ERROR_ACCESS_DENIED) {
        ctx->failed = 1;
        return 1;
    }

    // With IAM thread access, succeeds and preserves LastError.
    if (ctx->fn_enable_iam(&ctx->iam_key, TRUE) != TRUE) {
        ctx->failed = 2;
        return 2;
    }
    SetLastError(0x29470001u);
    if (ctx->fn_update_track(ctx->target_hwnd, &ctx->max_sz, &ctx->min_sz) != TRUE
        || GetLastError() != 0x29470001u) {
        ctx->failed = 3;
        return 3;
    }
    if (ctx->fn_enable_iam(&ctx->iam_key, FALSE) != TRUE) {
        ctx->failed = 4;
        return 4;
    }
    return 0;
}

int main(void) {
    CHECK(sizeof(SWM_CALLOUT_INFO) == 0x68u);

    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u != NULL && u32 != NULL);

    BIND(w32u, NtUserSetShellWindowEx, PFN_NtUserSetShellWindowEx);
    BIND(w32u, NtUserAcquireIAMKey, PFN_NtUserAcquireIAMKey);
    BIND(w32u, NtUserEnableIAMAccess, PFN_NtUserEnableIAMAccess);
    BIND(w32u, NtUserRegisterWindowArrangementCallout, PFN_NtUserRegisterWindowArrangementCallout);
    BIND(w32u, NtUserEnableShellWindowManagementBehavior, PFN_NtUserEnableShellWindowManagementBehavior);
    BIND(w32u, NtUserUpdateWindowTrackingInfo, PFN_UpdateWindowTrackingInfo);

    // #2585 is ordinal-only (-noname) in retail user32.dll.
    BIND_ORD(u32, 2585, pUserUpdateWindowTrackingInfo, PFN_UpdateWindowTrackingInfo);
    CHECK(GetProcAddress(u32, "UpdateWindowTrackingInfo") == NULL);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, SendMessageW, PFN_SendMessageW);
    BIND(u32, GetWindowRect, PFN_GetWindowRect);
    BIND(u32, ScreenToClient, PFN_ScreenToClient);
    BIND(u32, GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(u32, IsWindowArranged, PFN_IsWindowArranged);
    BIND(u32, MonitorFromWindow, PFN_MonitorFromWindow);
    BIND(u32, GetMonitorInfoW, PFN_GetMonitorInfoW);
    BIND(u32, SetThreadDpiAwarenessContext, PFN_SetThreadDpiAwarenessContext);

    g_def_wnd_proc = pDefWindowProcW;
    g_screen_to_client = pScreenToClient;

    void *saved_dpi = pSetThreadDpiAwarenessContext((void *)(intptr_t)-4);
    HINSTANCE hinst = GetModuleHandleW(NULL);

    static const WCHAR kPlainClass[] = L"ZeroMoves294PlainCls";
    static const WCHAR kCalloutClass[] = L"ZeroMoves294CalloutCls";

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = pDefWindowProcW;
    wc.hInstance = hinst;
    wc.lpszClassName = kPlainClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    wc.lpfnWndProc = callout_wndproc;
    wc.lpszClassName = kCalloutClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    DWORD top_style = WS_VISIBLE | WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MAXIMIZEBOX;
    HWND shell = pCreateWindowExW(0, kPlainClass, L"Shell", WS_POPUP, 0, 0, 100, 100, NULL, NULL, hinst, NULL);
    HWND callout = pCreateWindowExW(0, kCalloutClass, L"Callout", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    HWND msg_win = pCreateWindowExW(0, kPlainClass, L"Msg", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    HWND target = pCreateWindowExW(0, kPlainClass, L"Target", top_style, 80, 80, 360, 260, NULL, NULL, hinst, NULL);
    CHECK(shell != NULL && callout != NULL && msg_win != NULL && target != NULL);

    SIZE max_sz = { 600, 500 };
    SIZE min_sz = { 200, 200 };

    // 1. Invalid HWNDs -> ERROR_INVALID_WINDOW_HANDLE (1400).
    SetLastError(0);
    CHECK(pNtUserUpdateWindowTrackingInfo(NULL, &max_sz, &min_sz) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(pUserUpdateWindowTrackingInfo((HWND)(uintptr_t)0xDEADBEEFu, &max_sz, &min_sz) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // 2. Desktop & message-only windows return FALSE without changing LastError.
    SetLastError(0x29410001u);
    CHECK(pNtUserUpdateWindowTrackingInfo(pGetDesktopWindow(), &max_sz, &min_sz) == FALSE);
    CHECK(GetLastError() == 0x29410001u);

    SetLastError(0x29410002u);
    CHECK(pUserUpdateWindowTrackingInfo(msg_win, &max_sz, &min_sz) == FALSE);
    CHECK(GetLastError() == 0x29410002u);

    // 3. No SWM / cooperating drag yet -> ERROR_INVALID_STATE (5023).
    SetLastError(0);
    CHECK(pNtUserUpdateWindowTrackingInfo(target, &max_sz, &min_sz) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    // 4. Register shell, IAM, callout, and enable SWMB_SIZING_COOPERATION (0x40).
    CHECK(pNtUserSetShellWindowEx(shell, shell) == TRUE);
    uint64_t iam_key = 0;
    CHECK(pNtUserAcquireIAMKey(&iam_key) == TRUE && iam_key != 0);
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);
    CHECK(pNtUserRegisterWindowArrangementCallout(callout, TRUE) == TRUE);
    CHECK(pNtUserEnableShellWindowManagementBehavior(0x40u, 0x40u) == TRUE);

    // Non-arranged target resize does not invoke callout -> ERROR_INVALID_STATE.
    RECT orig_rc;
    CHECK(pGetWindowRect(target, &orig_rc) == TRUE);
    pSendMessageW(target, WM_NCLBUTTONDOWN, HTRIGHT, make_xy(orig_rc.right - 1, (orig_rc.top + orig_rc.bottom) / 2));
    CHECK(g_callout_count == 0u);
    SetLastError(0);
    CHECK(pNtUserUpdateWindowTrackingInfo(target, &max_sz, &min_sz) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);
    pSendMessageW(target, WM_KEYDOWN, VK_ESCAPE, 1);

    // 5. Snap target to left half of monitor via nonclient drag -> IsWindowArranged == TRUE.
    MONITORINFO mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = sizeof(mi);
    CHECK(pGetMonitorInfoW(pMonitorFromWindow(target, MONITOR_DEFAULTTONEAREST), &mi) == TRUE);
    CHECK(pIsWindowArranged(target) == FALSE);

    LPARAM edge_lp = client_xy(target, mi.rcMonitor.left, (mi.rcMonitor.top + mi.rcMonitor.bottom) / 2);
    pSendMessageW(target, WM_NCLBUTTONDOWN, HTCAPTION, make_xy(orig_rc.left + 80, orig_rc.top + 8));
    pSendMessageW(target, WM_LBUTTONUP, 0, edge_lp);
    CHECK(pIsWindowArranged(target) == TRUE);

    RECT snapped;
    CHECK(pGetWindowRect(target, &snapped) == TRUE);
    int work_w = mi.rcWork.right - mi.rcWork.left;
    int work_h = mi.rcWork.bottom - mi.rcWork.top;
    int half_w = snapped.right - snapped.left;
    int mid_y  = (snapped.top + snapped.bottom) / 2;
    CHECK(half_w > 160 && work_h > 200);

    // Corner resize (HTBOTTOMRIGHT) does NOT trigger shell size cooperation.
    pSendMessageW(target, WM_NCLBUTTONDOWN, HTBOTTOMRIGHT, make_xy(snapped.right - 1, snapped.bottom - 1));
    CHECK(g_callout_count == 0u);
    SetLastError(0);
    CHECK(pNtUserUpdateWindowTrackingInfo(target, &max_sz, &min_sz) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);
    pSendMessageW(target, WM_KEYDOWN, VK_ESCAPE, 1);

    // Keyboard resize (SC_SIZE + VK_RIGHT) does NOT trigger shell size cooperation.
    pSendMessageW(target, WM_SYSCOMMAND, SC_SIZE, 0);
    pSendMessageW(target, WM_KEYDOWN, VK_RIGHT, 1);
    CHECK(g_callout_count == 0u);
    SetLastError(0);
    CHECK(pNtUserUpdateWindowTrackingInfo(target, &max_sz, &min_sz) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);
    pSendMessageW(target, WM_KEYDOWN, VK_ESCAPE, 1);

    // Callout returning 0 declines participation -> ERROR_INVALID_STATE.
    g_callout_participate = 0;
    pSendMessageW(target, WM_NCLBUTTONDOWN, HTRIGHT, make_xy(snapped.right - 1, mid_y));
    CHECK(g_callout_count == 1u);
    SetLastError(0);
    CHECK(pNtUserUpdateWindowTrackingInfo(target, &max_sz, &min_sz) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);
    pSendMessageW(target, WM_KEYDOWN, VK_ESCAPE, 1);

    // 6. Active single-edge mouse resize on arranged window with callout participating.
    g_callout_participate = 1;
    int orig_x = snapped.right - 1;
    pSendMessageW(target, WM_NCLBUTTONDOWN, HTRIGHT, make_xy(orig_x, mid_y));
    CHECK(g_callout_count == 2u);
    CHECK(g_callout_last_hwnd == target);
    CHECK(g_callout_last_type == 2u);
    CHECK(g_callout_last_hit == (int32_t)HTRIGHT);

    int min_w1 = half_w - 60;
    if (min_w1 < 120) min_w1 = 120;
    int max_w1 = half_w + 80;
    if (max_w1 > work_w) max_w1 = work_w;
    max_sz.cx = max_w1;
    max_sz.cy = work_h;
    min_sz.cx = min_w1;
    min_sz.cy = (work_h < 200) ? work_h : 200;

    // Cross-thread privilege gate: non-IAM worker fails ERROR_ACCESS_DENIED, then succeeds with IAM.
    TrackWorkerCtx wctx;
    wctx.fn_enable_iam = pNtUserEnableIAMAccess;
    wctx.fn_update_track = pNtUserUpdateWindowTrackingInfo;
    wctx.iam_key = iam_key;
    wctx.target_hwnd = target;
    wctx.max_sz = max_sz;
    wctx.min_sz = min_sz;
    wctx.failed = -1;
    HANDLE th = CreateThread(NULL, 0, track_worker, &wctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 15000) == WAIT_OBJECT_0);
    CloseHandle(th);
    CHECK(wctx.failed == 0);

    // Live WM_MOUSEMOVE clamping proves real effect on nonclient drag bounds.
    RECT live;
    pSendMessageW(target, WM_MOUSEMOVE, 1, client_xy(target, orig_x + 180, mid_y));
    CHECK(pGetWindowRect(target, &live) == TRUE);
    CHECK((live.right - live.left) == max_w1);

    pSendMessageW(target, WM_MOUSEMOVE, 1, client_xy(target, orig_x - 160, mid_y));
    CHECK(pGetWindowRect(target, &live) == TRUE);
    CHECK((live.right - live.left) == min_w1);

    // SEH fault paths (NULL & PAGE_NOACCESS) return FALSE preserving LastError.
    void *noaccess = VirtualAlloc(NULL, PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(noaccess != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(noaccess, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    SetLastError(0x29410101u);
    CHECK(pNtUserUpdateWindowTrackingInfo(target, NULL, &min_sz) == FALSE);
    CHECK(GetLastError() == 0x29410101u);

    SetLastError(0x29410102u);
    CHECK(pUserUpdateWindowTrackingInfo(target, &max_sz, (const SIZE *)noaccess) == FALSE);
    CHECK(GetLastError() == 0x29410102u);

    // Parameter validation errors -> ERROR_INVALID_PARAMETER (87).
    SIZE bad_zero = { 0, 200 };
    SetLastError(0);
    CHECK(pNtUserUpdateWindowTrackingInfo(target, &max_sz, &bad_zero) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SIZE bad_inverted = { min_w1 - 10, work_h };
    SetLastError(0);
    CHECK(pUserUpdateWindowTrackingInfo(target, &bad_inverted, &min_sz) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Exceeding monitor work area returns FALSE preserving LastError.
    SIZE too_wide = { work_w + 1, work_h };
    SetLastError(0x29410103u);
    CHECK(pNtUserUpdateWindowTrackingInfo(target, &too_wide, &min_sz) == FALSE);
    CHECK(GetLastError() == 0x29410103u);

    // Enabling SWMB_DISABLE_SIZING_COOPERATION (0x08) blocks updates with ERROR_INVALID_STATE.
    CHECK(pNtUserEnableShellWindowManagementBehavior(0x08u, 0x08u) == TRUE);
    SetLastError(0);
    CHECK(pUserUpdateWindowTrackingInfo(target, &max_sz, &min_sz) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);
    CHECK(pNtUserEnableShellWindowManagementBehavior(0x08u, 0u) == TRUE);

    // Tighten further via user32!#2585; wider bounds cannot relax tighter limits.
    int min_w2 = half_w - 30;
    if (min_w2 < min_w1) min_w2 = min_w1;
    int max_w2 = half_w + 40;
    if (max_w2 > max_w1) max_w2 = max_w1;
    SIZE max2 = { max_w2, work_h };
    SIZE min2 = { min_w2, min_sz.cy };

    SetLastError(0x29410104u);
    CHECK(pUserUpdateWindowTrackingInfo(target, &max2, &min2) == TRUE);
    CHECK(GetLastError() == 0x29410104u);

    CHECK(pNtUserUpdateWindowTrackingInfo(target, &max_sz, &min_sz) == TRUE);

    pSendMessageW(target, WM_MOUSEMOVE, 1, client_xy(target, orig_x + 180, mid_y));
    CHECK(pGetWindowRect(target, &live) == TRUE);
    CHECK((live.right - live.left) == max_w2);

    pSendMessageW(target, WM_MOUSEMOVE, 1, client_xy(target, orig_x - 160, mid_y));
    CHECK(pGetWindowRect(target, &live) == TRUE);
    CHECK((live.right - live.left) == min_w2);

    // Ending drag clears active sizing session -> ERROR_INVALID_STATE.
    pSendMessageW(target, WM_KEYDOWN, VK_ESCAPE, 1);
    SetLastError(0);
    CHECK(pNtUserUpdateWindowTrackingInfo(target, &max2, &min2) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    CHECK(VirtualFree(noaccess, 0, MEM_RELEASE) == TRUE);
    CHECK(pDestroyWindow(target) == TRUE);
    CHECK(pDestroyWindow(msg_win) == TRUE);
    CHECK(pDestroyWindow(callout) == TRUE);
    CHECK(pDestroyWindow(shell) == TRUE);
    pSetThreadDpiAwarenessContext(saved_dpi);
    CHECK(pUnregisterClassW(kCalloutClass, hinst) == TRUE);
    CHECK(pUnregisterClassW(kPlainClass, hinst) == TRUE);

    puts("PASS zero_moves294");
    return 0;
}
