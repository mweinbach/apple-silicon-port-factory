// Verified Win64 dynamic guest test for win32u!NtUserSetFallbackForeground
// (win32u/shell286.rs using win32u/iam284.rs and user32/input.rs activation).
//
// Retail Win64 evidence:
// - Windows 10 10.0.19041.329 & Windows 11 10.0.22000.194 win32kfull.sys + PDB:
//   - NtUserSetFallbackForeground (19041 0x202120, 22000 0x1ff6e0) ->
//     _SetFallbackForeground (19041 0x1d2b94, 22000 0x1d11ac)
// - USER32 ordinal #2511 omitted: reused on Windows 11 10.0.28000.1516
//   (user32.dll 0x97650 -> win32u!NtUserSetShellSpecialWindow; previously
//   NtUserSetFallbackForeground in 10.0.10240.18394 0x34440 & 10.0.26100.712 0x74400).
//
// Exercises:
// - Pre-IAM gate: NtUserSetFallbackForeground fails ERROR_ACCESS_DENIED even
//   on invalid arguments or bogus HWND.
// - Shell window registration + IAM key acquisition + NtUserEnableIAMAccess:
//   - Polarity checks, bogus/desktop/child/msg-only/destroyed rejections
//     (ERROR_INVALID_PARAMETER), top-level & owned popup registration
//     (fSet == 1 and fSet == 2), NULL+FALSE clear, LastError preservation.
// - Observable foreground activation effect:
//   - Baseline without fallback: hiding active foreground selects decoy
//     (placed ahead of fallback in Z-order).
//   - With visible enabled fallback set: hiding foreground and destroying
//     foreground both select fallback via GetForegroundWindow ahead of decoy.
//   - Hidden fallback target: allowed at registration, rejected at activation
//     (GetForegroundWindow selects decoy, never hidden fallback).
//   - Disabled visible fallback target: allowed at registration, rejected at
//     activation (GetForegroundWindow selects decoy, never disabled fallback).
// - Cross-thread IAM enforcement and revocation.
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
#ifndef HWND_TOP
#define HWND_TOP ((HWND)0)
#endif
#ifndef HWND_MESSAGE
#define HWND_MESSAGE ((HWND)(intptr_t)-3)
#endif
#ifndef SW_HIDE
#define SW_HIDE 0
#endif
#ifndef SW_SHOWNOACTIVATE
#define SW_SHOWNOACTIVATE 4
#endif
#ifndef SW_SHOW
#define SW_SHOW 5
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

typedef BOOL    (WINAPI *PFN_NtUserSetShellWindowEx)(HWND, HWND);
typedef BOOL    (WINAPI *PFN_NtUserAcquireIAMKey)(uint64_t *);
typedef BOOL    (WINAPI *PFN_NtUserEnableIAMAccess)(const uint64_t *, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserSetFallbackForeground)(HWND, BOOL);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef BOOL    (WINAPI *PFN_ShowWindow)(HWND, int);
typedef BOOL    (WINAPI *PFN_EnableWindow)(HWND, BOOL);
typedef BOOL    (WINAPI *PFN_IsWindowVisible)(HWND);
typedef BOOL    (WINAPI *PFN_SetWindowPos)(HWND, HWND, int, int, int, int, UINT);
typedef BOOL    (WINAPI *PFN_SetForegroundWindow)(HWND);
typedef HWND    (WINAPI *PFN_GetForegroundWindow)(void);

typedef struct {
    PFN_NtUserEnableIAMAccess       fn_enable_iam;
    PFN_NtUserSetFallbackForeground fn_set_fallback;
    uint64_t                        iam_key;
    HWND                            target;
    volatile int                    failed;
} WorkerCtx;

static DWORD WINAPI iam_worker_proc(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    ctx->failed = 0;

    // Without IAM grant, fails with ERROR_ACCESS_DENIED.
    SetLastError(0);
    if (ctx->fn_set_fallback(ctx->target, TRUE) != FALSE
        || GetLastError() != ERROR_ACCESS_DENIED) {
        ctx->failed = 1;
        return 1;
    }

    // Grant IAM on this worker thread -> succeeds preserving LastError.
    if (ctx->fn_enable_iam(&ctx->iam_key, TRUE) != TRUE) {
        ctx->failed = 2;
        return 2;
    }
    SetLastError(0x61610001u);
    if (ctx->fn_set_fallback(ctx->target, TRUE) != TRUE
        || GetLastError() != 0x61610001u) {
        ctx->failed = 3;
        return 3;
    }

    // Revoke IAM on this worker thread -> denied again.
    if (ctx->fn_enable_iam(&ctx->iam_key, FALSE) != TRUE) {
        ctx->failed = 4;
        return 4;
    }
    SetLastError(0);
    if (ctx->fn_set_fallback(ctx->target, TRUE) != FALSE
        || GetLastError() != ERROR_ACCESS_DENIED) {
        ctx->failed = 5;
        return 5;
    }
    return 0;
}

static int order_top_to_bottom(
    PFN_SetWindowPos fn_swp,
    HWND top,
    HWND mid,
    HWND bot
) {
    UINT flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    CHECK(fn_swp(bot, HWND_TOP, 0, 0, 0, 0, flags) == TRUE);
    CHECK(fn_swp(mid, HWND_TOP, 0, 0, 0, 0, flags) == TRUE);
    CHECK(fn_swp(top, HWND_TOP, 0, 0, 0, 0, flags) == TRUE);
    return 0;
}

int main(void) {
    HMODULE user32 = LoadLibraryA("user32.dll");
    HMODULE win32u = LoadLibraryA("win32u.dll");
    CHECK(user32 != NULL && win32u != NULL);

    BIND(win32u, NtUserSetShellWindowEx, PFN_NtUserSetShellWindowEx);
    BIND(win32u, NtUserAcquireIAMKey, PFN_NtUserAcquireIAMKey);
    BIND(win32u, NtUserEnableIAMAccess, PFN_NtUserEnableIAMAccess);
    BIND(win32u, NtUserSetFallbackForeground, PFN_NtUserSetFallbackForeground);

    BIND(user32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(user32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(user32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(user32, DestroyWindow, PFN_DestroyWindow);
    BIND(user32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(user32, GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(user32, ShowWindow, PFN_ShowWindow);
    BIND(user32, EnableWindow, PFN_EnableWindow);
    BIND(user32, IsWindowVisible, PFN_IsWindowVisible);
    BIND(user32, SetWindowPos, PFN_SetWindowPos);
    BIND(user32, SetForegroundWindow, PFN_SetForegroundWindow);
    BIND(user32, GetForegroundWindow, PFN_GetForegroundWindow);

    HINSTANCE hinst = GetModuleHandleW(NULL);
    const wchar_t *kClass = L"zero_shell286_cls";

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = pDefWindowProcW;
    wc.hInstance = hinst;
    wc.lpszClassName = kClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND desktop = pGetDesktopWindow();
    CHECK(desktop != NULL);

    HWND shell = pCreateWindowExW(0, kClass, NULL, WS_POPUP, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND fb = pCreateWindowExW(0, kClass, NULL, WS_POPUP | WS_VISIBLE, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND decoy = pCreateWindowExW(0, kClass, NULL, WS_POPUP | WS_VISIBLE, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND fg_hide = pCreateWindowExW(0, kClass, NULL, WS_POPUP | WS_VISIBLE, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND owned = pCreateWindowExW(0, kClass, NULL, WS_POPUP, 0, 0, 32, 32, fb, NULL, hinst, NULL);
    HWND child = pCreateWindowExW(0, kClass, NULL, WS_CHILD, 0, 0, 16, 16, fb, NULL, hinst, NULL);
    HWND msg_only = pCreateWindowExW(0, kClass, NULL, 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    CHECK(shell && fb && decoy && fg_hide && owned && child && msg_only);

    // 1. Pre-IAM gate: checks IAM before argument or HWND validation.
    SetLastError(0);
    CHECK(pNtUserSetFallbackForeground(NULL, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0);
    CHECK(pNtUserSetFallbackForeground(fb, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0);
    CHECK(pNtUserSetFallbackForeground((HWND)(uintptr_t)0x12345678u, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // 2. Register shell window, acquire IAM key, and enable IAM on calling thread.
    CHECK(pNtUserSetShellWindowEx(shell, shell) == TRUE);

    uint64_t iam_key = 0;
    CHECK(pNtUserAcquireIAMKey(&iam_key) == TRUE);
    CHECK(iam_key != 0);
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);

    // 3. Polarity & window eligibility validation under IAM.
    SetLastError(0);
    CHECK(pNtUserSetFallbackForeground(NULL, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetFallbackForeground(fb, FALSE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetFallbackForeground((HWND)(uintptr_t)0x12345678u, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetFallbackForeground(desktop, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetFallbackForeground(child, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetFallbackForeground(msg_only, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // 4. Positive registration, owned popup + fSet != 1, clear, destroyed retirement.
    SetLastError(0x22220001u);
    CHECK(pNtUserSetFallbackForeground(fb, TRUE) == TRUE);
    CHECK(GetLastError() == 0x22220001u);

    SetLastError(0x22220002u);
    CHECK(pNtUserSetFallbackForeground(owned, 2) == TRUE);
    CHECK(GetLastError() == 0x22220002u);

    SetLastError(0x22220003u);
    CHECK(pNtUserSetFallbackForeground(NULL, FALSE) == TRUE);
    CHECK(GetLastError() == 0x22220003u);

    CHECK(pNtUserSetFallbackForeground(owned, TRUE) == TRUE);
    CHECK(pDestroyWindow(owned) == TRUE);
    SetLastError(0);
    CHECK(pNtUserSetFallbackForeground(owned, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // 5. Baseline without fallback: decoy is above fb in Z-order and wins on hide.
    CHECK(!order_top_to_bottom(pSetWindowPos, fg_hide, decoy, fb));
    CHECK(pSetForegroundWindow(fg_hide) == TRUE);
    CHECK(pGetForegroundWindow() == fg_hide);
    CHECK(pShowWindow(fg_hide, SW_HIDE) == TRUE);
    CHECK(pGetForegroundWindow() == decoy);

    // 6. Hide foreground with visible enabled fallback set: selects fb ahead of decoy.
    CHECK(pNtUserSetFallbackForeground(fb, TRUE) == TRUE);
    pShowWindow(fg_hide, SW_SHOW);
    CHECK(pIsWindowVisible(fg_hide) == TRUE);
    CHECK(!order_top_to_bottom(pSetWindowPos, fg_hide, decoy, fb));
    CHECK(pSetForegroundWindow(fg_hide) == TRUE);
    CHECK(pGetForegroundWindow() == fg_hide);
    CHECK(pShowWindow(fg_hide, SW_HIDE) == TRUE);
    CHECK(pGetForegroundWindow() == fb);

    // 7. Destroy foreground with visible enabled fallback set: selects fb ahead of decoy.
    HWND fg_destroy = pCreateWindowExW(0, kClass, NULL, WS_POPUP | WS_VISIBLE, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    CHECK(fg_destroy != NULL);
    CHECK(!order_top_to_bottom(pSetWindowPos, fg_destroy, decoy, fb));
    CHECK(pSetForegroundWindow(fg_destroy) == TRUE);
    CHECK(pGetForegroundWindow() == fg_destroy);
    CHECK(pDestroyWindow(fg_destroy) == TRUE);
    CHECK(pGetForegroundWindow() == fb);

    // 8. Hidden fallback target: allowed at registration, rejected at activation.
    CHECK(pShowWindow(fb, SW_HIDE) == TRUE);
    CHECK(pIsWindowVisible(fb) == FALSE);
    SetLastError(0x22220004u);
    CHECK(pNtUserSetFallbackForeground(fb, TRUE) == TRUE);
    CHECK(GetLastError() == 0x22220004u);

    pShowWindow(fg_hide, SW_SHOW);
    CHECK(!order_top_to_bottom(pSetWindowPos, fg_hide, decoy, fb));
    CHECK(pSetForegroundWindow(fg_hide) == TRUE);
    CHECK(pGetForegroundWindow() == fg_hide);
    CHECK(pShowWindow(fg_hide, SW_HIDE) == TRUE);
    HWND after_hidden = pGetForegroundWindow();
    CHECK(after_hidden != fb);
    CHECK(after_hidden != fg_hide);
    CHECK(after_hidden == decoy);

    // 9. Disabled visible fallback target: allowed at registration, rejected at activation.
    pShowWindow(fb, SW_SHOWNOACTIVATE);
    CHECK(pIsWindowVisible(fb) == TRUE);
    CHECK(pEnableWindow(fb, FALSE) == FALSE);
    SetLastError(0x22220005u);
    CHECK(pNtUserSetFallbackForeground(fb, TRUE) == TRUE);
    CHECK(GetLastError() == 0x22220005u);

    pShowWindow(fg_hide, SW_SHOW);
    CHECK(!order_top_to_bottom(pSetWindowPos, fg_hide, decoy, fb));
    CHECK(pSetForegroundWindow(fg_hide) == TRUE);
    CHECK(pGetForegroundWindow() == fg_hide);
    CHECK(pShowWindow(fg_hide, SW_HIDE) == TRUE);
    HWND after_disabled = pGetForegroundWindow();
    CHECK(after_disabled != fb);
    CHECK(after_disabled != fg_hide);
    CHECK(after_disabled == decoy);
    CHECK(pEnableWindow(fb, TRUE) == TRUE);

    // 10. Cross-thread IAM enforcement.
    WorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.fn_enable_iam = pNtUserEnableIAMAccess;
    wctx.fn_set_fallback = pNtUserSetFallbackForeground;
    wctx.iam_key = iam_key;
    wctx.target = fb;

    HANDLE hthr = CreateThread(NULL, 0, iam_worker_proc, &wctx, 0, NULL);
    CHECK(hthr != NULL);
    CHECK(WaitForSingleObject(hthr, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0);
    CHECK(CloseHandle(hthr));

    // 11. Clear fallback, revoke IAM, destroy shell & remaining windows.
    CHECK(pNtUserSetFallbackForeground(NULL, FALSE) == TRUE);
    CHECK(pNtUserEnableIAMAccess(&iam_key, FALSE) == TRUE);

    SetLastError(0);
    CHECK(pNtUserSetFallbackForeground(fb, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(pDestroyWindow(shell) == TRUE);

    SetLastError(0);
    CHECK(pNtUserSetFallbackForeground(fb, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(pDestroyWindow(fg_hide) == TRUE);
    CHECK(pDestroyWindow(decoy) == TRUE);
    CHECK(pDestroyWindow(fb) == TRUE);
    CHECK(pDestroyWindow(msg_only) == TRUE);
    CHECK(pUnregisterClassW(kClass, hinst) == TRUE);

    puts("PASS zero_shell286");
    return 0;
}
