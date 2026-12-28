// Verified Win64 dynamic guest test for win32u!NtUserSetActivationFilter and
// its real minimize-activation consumer (SkipWindowOnMonitor /
// xxxActivateOnMinimize) in win32u/filter292.rs.
//
// Retail Win64/x86 evidence:
// - Windows 10 10.0.19041.329, Windows 11 10.0.22000.194 & 10.0.26100.863
//   win32kfull.sys + win32kfull.pdb:
//   - NtUserSetActivationFilter (19041 0x8380, 22000 0x3ff0, 26100 0x246bb0)
//   - _SetActivationFilter (19041 0x8440, 22000 0x40a4, 26100 0x1f7bf8)
//   - _FindActivationFilterWindow (19041 0xaddd4, 22000 0xa114c, 26100 0x1f7cb8)
//   - SkipWindowOnMonitor (19041 0x50a74, 22000 0xe2488, 26100 0xddf00)
//   - xxxActivateOnMinimize (19041 0x5047c -> SkipWindowOnMonitor at 0x50575)
//   - xxxFreeWindow & CleanupShellWindowManagement / CleanupActivationFiltersForDesktop
//
// Exercises:
// - Pre-IAM gate: fails ERROR_ACCESS_DENIED even on NULL HWND.
// - Handle/thread validation: NULL, bogus, desktop, and non-IAM-owner windows
//   fail with ERROR_INVALID_PARAMETER (87).
// - Cross-thread IAM semantics: a worker granted IAM access can configure an
//   IAM-owner thread's window, while neither thread can configure a non-owner
//   thread's window.
// - Retail _SetActivationFilter list retention: flags == 0 returns FALSE
//   preserving LastError before first insert, and returns TRUE repeatedly once
//   inserted until DestroyWindow or shell teardown removes the entry.
// - Real activation consumer: minimizing active top-level w1 activates visible
//   top-level w2 on the same monitor (GetActiveWindow/GetForegroundWindow == w2,
//   WM_ACTIVATE delivered to w2); activating a desktop activation filter on
//   that monitor suppresses w2 activation on minimize; moving the filter
//   off-screen (different HMONITOR), clearing flags to 0, destroying the filter
//   window, or destroying the shell window restores w2 activation on minimize.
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
#ifndef WM_ACTIVATE
#define WM_ACTIVATE 0x0006u
#endif
#ifndef SW_SHOW
#define SW_SHOW 5
#endif
#ifndef SW_MINIMIZE
#define SW_MINIMIZE 6
#endif
#ifndef SW_RESTORE
#define SW_RESTORE 9
#endif
#ifndef SWP_NOZORDER
#define SWP_NOZORDER 0x0004u
#endif
#ifndef SWP_NOACTIVATE
#define SWP_NOACTIVATE 0x0010u
#endif

typedef BOOL    (WINAPI *PFN_NtUserSetShellWindowEx)(HWND, HWND);
typedef BOOL    (WINAPI *PFN_NtUserAcquireIAMKey)(uint64_t *);
typedef BOOL    (WINAPI *PFN_NtUserEnableIAMAccess)(const uint64_t *, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserSetActivationFilter)(HWND, DWORD);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef BOOL    (WINAPI *PFN_ShowWindow)(HWND, int);
typedef BOOL    (WINAPI *PFN_SetWindowPos)(HWND, HWND, int, int, int, int, UINT);
typedef HWND    (WINAPI *PFN_SetActiveWindow)(HWND);
typedef HWND    (WINAPI *PFN_GetActiveWindow)(void);
typedef HWND    (WINAPI *PFN_GetForegroundWindow)(void);

static PFN_DefWindowProcW g_DefWindowProcW = NULL;
static HWND               g_watch_w2 = NULL;
static volatile LONG      g_w2_activates = 0;

static LRESULT CALLBACK filter_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_ACTIVATE && (wp & 0xFFFFu) != 0u && hwnd == g_watch_w2) {
        InterlockedIncrement(&g_w2_activates);
    }
    return g_DefWindowProcW(hwnd, msg, wp, lp);
}

typedef struct {
    PFN_CreateWindowExW           fn_create;
    PFN_DestroyWindow             fn_destroy;
    PFN_NtUserEnableIAMAccess     fn_enable_iam;
    PFN_NtUserSetActivationFilter fn_set_filter;
    HINSTANCE                     hinst;
    const wchar_t                *cls;
    uint64_t                      iam_key;
    HWND                          owner_filt;
    HANDLE                        ev_ready;
    HANDLE                        ev_done;
    HWND                          worker_win;
    volatile int                  failed;
} WorkerCtx;

static DWORD WINAPI filter_worker_proc(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    ctx->failed = 0;

    HWND w = ctx->fn_create(0, ctx->cls, NULL, WS_POPUP, 30, 30, 64, 64, NULL, NULL, ctx->hinst, NULL);
    if (!w) {
        ctx->failed = 1;
        SetEvent(ctx->ev_ready);
        return 1;
    }
    ctx->worker_win = w;

    // 1. Without IAM grant on this thread -> ERROR_ACCESS_DENIED.
    SetLastError(0);
    if (ctx->fn_set_filter(ctx->owner_filt, 1u) != FALSE
        || GetLastError() != ERROR_ACCESS_DENIED) {
        ctx->failed = 2;
        goto cleanup;
    }

    // 2. With IAM grant: calling on IAM-owner's window succeeds; calling on
    //    this worker's own window fails ERROR_INVALID_PARAMETER (not IsIAMThread).
    if (ctx->fn_enable_iam(&ctx->iam_key, TRUE) != TRUE) {
        ctx->failed = 3;
        goto cleanup;
    }

    SetLastError(0x71710001u);
    if (ctx->fn_set_filter(ctx->owner_filt, 1u) != TRUE
        || GetLastError() != 0x71710001u) {
        ctx->failed = 4;
        goto cleanup;
    }
    if (ctx->fn_set_filter(ctx->owner_filt, 0u) != TRUE) {
        ctx->failed = 5;
        goto cleanup;
    }

    SetLastError(0);
    if (ctx->fn_set_filter(w, 1u) != FALSE
        || GetLastError() != ERROR_INVALID_PARAMETER) {
        ctx->failed = 6;
        goto cleanup;
    }

    SetEvent(ctx->ev_ready);
    WaitForSingleObject(ctx->ev_done, 5000u);

    if (ctx->fn_enable_iam(&ctx->iam_key, FALSE) != TRUE) {
        ctx->failed = 7;
    }
    ctx->fn_destroy(w);
    return ctx->failed ? 1u : 0u;

cleanup:
    SetEvent(ctx->ev_ready);
    WaitForSingleObject(ctx->ev_done, 5000u);
    ctx->fn_destroy(w);
    return 1u;
}

int main(void) {
    HMODULE user32 = LoadLibraryA("user32.dll");
    HMODULE win32u = LoadLibraryA("win32u.dll");
    CHECK(user32 != NULL && win32u != NULL);

    BIND(win32u, NtUserSetShellWindowEx, PFN_NtUserSetShellWindowEx);
    BIND(win32u, NtUserAcquireIAMKey, PFN_NtUserAcquireIAMKey);
    BIND(win32u, NtUserEnableIAMAccess, PFN_NtUserEnableIAMAccess);
    BIND(win32u, NtUserSetActivationFilter, PFN_NtUserSetActivationFilter);
    PFN_NtUserSetActivationFilter user_filter =
        (PFN_NtUserSetActivationFilter)(void *)GetProcAddress(user32, MAKEINTRESOURCEA(2556));
    CHECK(user_filter && !GetProcAddress(user32, "SetActivationFilter"));

    BIND(user32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(user32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(user32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(user32, DestroyWindow, PFN_DestroyWindow);
    BIND(user32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(user32, GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(user32, ShowWindow, PFN_ShowWindow);
    BIND(user32, SetWindowPos, PFN_SetWindowPos);
    BIND(user32, SetActiveWindow, PFN_SetActiveWindow);
    BIND(user32, GetActiveWindow, PFN_GetActiveWindow);
    BIND(user32, GetForegroundWindow, PFN_GetForegroundWindow);

    g_DefWindowProcW = pDefWindowProcW;

    HINSTANCE hinst = GetModuleHandleW(NULL);
    const wchar_t *kClass = L"zero_filter292_cls";

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = filter_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND desktop = pGetDesktopWindow();
    CHECK(desktop != NULL);

    HWND shell = pCreateWindowExW(0, kClass, NULL, WS_POPUP, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND filt  = pCreateWindowExW(0, kClass, NULL, WS_POPUP, 30, 30, 64, 64, NULL, NULL, hinst, NULL);
    HWND filt2 = pCreateWindowExW(0, kClass, NULL, WS_POPUP, 30, 30, 64, 64, NULL, NULL, hinst, NULL);
    HWND w1    = pCreateWindowExW(0, kClass, NULL, WS_POPUP | WS_VISIBLE, 10, 10, 80, 80, NULL, NULL, hinst, NULL);
    HWND w2    = pCreateWindowExW(0, kClass, NULL, WS_POPUP | WS_VISIBLE, 20, 20, 80, 80, NULL, NULL, hinst, NULL);
    CHECK(shell && filt && filt2 && w1 && w2);

    // 1. Pre-IAM: denies with ERROR_ACCESS_DENIED even on NULL HWND.
    SetLastError(0);
    CHECK(pNtUserSetActivationFilter(NULL, 1u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Register shell, acquire IAM key, enable IAM access on owner thread.
    CHECK(pNtUserSetShellWindowEx(shell, shell) == TRUE);
    uint64_t iam_key = 0;
    CHECK(pNtUserAcquireIAMKey(&iam_key) == TRUE);
    CHECK(iam_key != 0);
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);

    // 2. Invalid, bogus, and desktop handles map to ERROR_INVALID_PARAMETER.
    SetLastError(0);
    CHECK(pNtUserSetActivationFilter(NULL, 1u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetActivationFilter((HWND)(uintptr_t)0x12345678u, 1u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetActivationFilter(desktop, 1u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // 3. flags == 0 on a never-added IAM-owner window returns FALSE preserving LastError.
    SetLastError(0x29200001u);
    CHECK(pNtUserSetActivationFilter(filt, 0u) == FALSE);
    CHECK(GetLastError() == 0x29200001u);

    // 4. Cross-thread IAM + IsIAMThread(pwnd->head.pti) validation.
    WorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.fn_create = pCreateWindowExW;
    wctx.fn_destroy = pDestroyWindow;
    wctx.fn_enable_iam = pNtUserEnableIAMAccess;
    wctx.fn_set_filter = pNtUserSetActivationFilter;
    wctx.hinst = hinst;
    wctx.cls = kClass;
    wctx.iam_key = iam_key;
    wctx.owner_filt = filt2;
    wctx.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    wctx.ev_done = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(wctx.ev_ready != NULL && wctx.ev_done != NULL);

    HANDLE hthr = CreateThread(NULL, 0, filter_worker_proc, &wctx, 0, NULL);
    CHECK(hthr != NULL);
    CHECK(WaitForSingleObject(wctx.ev_ready, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.worker_win != NULL);

    // Owner thread attempting to filter worker's window fails ERROR_INVALID_PARAMETER.
    SetLastError(0);
    CHECK(pNtUserSetActivationFilter(wctx.worker_win, 1u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetEvent(wctx.ev_done);
    CHECK(WaitForSingleObject(hthr, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0);
    CHECK(CloseHandle(hthr));
    CHECK(CloseHandle(wctx.ev_ready));
    CHECK(CloseHandle(wctx.ev_done));

    // 5. Real activation consumer: minimizing active w1 activates w2 unless an
    //    active filter covers w2's monitor.
    g_watch_w2 = w2;
    g_w2_activates = 0;

    pShowWindow(w2, SW_SHOW);
    pShowWindow(w1, SW_SHOW);
    pSetActiveWindow(w1);
    CHECK(pGetActiveWindow() == w1);

    // Baseline without active filter: minimizing w1 activates w2.
    LONG before = g_w2_activates;
    pShowWindow(w1, SW_MINIMIZE);
    CHECK(pGetActiveWindow() == w2);
    CHECK(pGetForegroundWindow() == w2);
    CHECK(g_w2_activates == before + 1);

    // Restore w1, activate filter on same monitor -> minimizing w1 skips w2.
    pShowWindow(w1, SW_RESTORE);
    CHECK(pGetActiveWindow() == w1);

    SetLastError(0x29200002u);
    CHECK(user_filter(filt, 1u) == TRUE);
    CHECK(GetLastError() == 0x29200002u);

    before = g_w2_activates;
    pShowWindow(w1, SW_MINIMIZE);
    CHECK(pGetActiveWindow() == NULL);
    CHECK(pGetForegroundWindow() == NULL);
    CHECK(g_w2_activates == before);

    // Move filter off-screen (HMONITOR == NULL != w2's primary monitor) -> w2 activates.
    pShowWindow(w1, SW_RESTORE);
    CHECK(pSetWindowPos(filt, NULL, -20000, -20000, 64, 64, SWP_NOZORDER | SWP_NOACTIVATE) == TRUE);
    before = g_w2_activates;
    pShowWindow(w1, SW_MINIMIZE);
    CHECK(pGetActiveWindow() == w2);
    CHECK(g_w2_activates == before + 1);

    // Move filter back onto primary monitor -> skips w2 again.
    pShowWindow(w1, SW_RESTORE);
    CHECK(pSetWindowPos(filt, NULL, 30, 30, 64, 64, SWP_NOZORDER | SWP_NOACTIVATE) == TRUE);
    before = g_w2_activates;
    pShowWindow(w1, SW_MINIMIZE);
    CHECK(pGetActiveWindow() == NULL);
    CHECK(g_w2_activates == before);

    // Clearing flags == 0 retains entry (returns TRUE repeatedly) and re-allows w2.
    pShowWindow(w1, SW_RESTORE);
    SetLastError(0x29200003u);
    CHECK(pNtUserSetActivationFilter(filt, 0u) == TRUE);
    CHECK(GetLastError() == 0x29200003u);
    CHECK(pNtUserSetActivationFilter(filt, 0u) == TRUE);

    before = g_w2_activates;
    pShowWindow(w1, SW_MINIMIZE);
    CHECK(pGetActiveWindow() == w2);
    CHECK(g_w2_activates == before + 1);

    // Re-enable filter, destroy filt -> xxxFreeWindow teardown re-allows w2.
    pShowWindow(w1, SW_RESTORE);
    CHECK(pNtUserSetActivationFilter(filt, 2u) == TRUE);
    CHECK(pDestroyWindow(filt) == TRUE);

    before = g_w2_activates;
    pShowWindow(w1, SW_MINIMIZE);
    CHECK(pGetActiveWindow() == w2);
    CHECK(g_w2_activates == before + 1);

    // Re-enable on filt2, destroy shell -> CleanupShellWindowManagement clears filters & IAM.
    pShowWindow(w1, SW_RESTORE);
    CHECK(pNtUserSetActivationFilter(filt2, 1u) == TRUE);
    CHECK(pDestroyWindow(shell) == TRUE);

    SetLastError(0);
    CHECK(pNtUserSetActivationFilter(filt2, 1u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    before = g_w2_activates;
    pShowWindow(w1, SW_MINIMIZE);
    CHECK(pGetActiveWindow() == w2);
    CHECK(g_w2_activates == before + 1);

    g_watch_w2 = NULL;
    CHECK(pDestroyWindow(w2) == TRUE);
    CHECK(pDestroyWindow(w1) == TRUE);
    CHECK(pDestroyWindow(filt2) == TRUE);
    CHECK(pUnregisterClassW(kClass, hinst) == TRUE);

    puts("PASS zero_filter292");
    return 0;
}
