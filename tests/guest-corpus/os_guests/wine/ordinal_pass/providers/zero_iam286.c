// Verified Win64 dynamic guest test for USER32 ordinal-only (-noname) IAM/SWM
// wrappers (user32/iam286.rs) forwarding to win32u/iam284.rs:
// - user32!#2509 AcquireIAMKey(uint64_t *key_out) -> BOOL
// - user32!#2510 EnableIAMAccess(uint64_t key, BOOL enable) -> BOOL (by-value key)
// - user32!#2564 RegisterWindowArrangementCallout(HWND hwnd, BOOL reg) -> BOOL
// - user32!#2567 EnableShellWindowManagementBehavior(ULONG mask, ULONG flags) -> BOOL
//
// Retail Win64 PE/PDB corroboration across historical and current builds
// (user32.dll + user32.pdb 10.0.10240.18394, 10.0.26100.712, 10.0.28000.1516;
// win32kfull 10.0.14393.1480, 10.0.19041.1023, 10.0.22000.1042, 10.0.26100.863):
// - Zero ordinal reuse across all builds; all four remain -noname in user32.dll.
// - #2510 (anonymous `2510 stub @` in Wine user32.spec) preserves the by-value
//   `BOOL EnableIAMAccess(ULONG64 key, BOOL enable)` caller ABI across TH1..28000,
//   spilling `rcx` to `[rsp+8]` and calling `win32u!NtUserEnableIAMAccess(&key, enable)`.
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

#define PAGE_STRIDE 0x4000u

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_ALREADY_REGISTERED
#define ERROR_ALREADY_REGISTERED 1242u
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

typedef BOOL (WINAPI *PFN_AcquireIAMKey)(uint64_t *);
typedef BOOL (WINAPI *PFN_EnableIAMAccess)(uint64_t, BOOL);
typedef BOOL (WINAPI *PFN_RegisterWindowArrangementCallout)(HWND, BOOL);
typedef BOOL (WINAPI *PFN_EnableShellWindowManagementBehavior)(ULONG, ULONG);

typedef BOOL (WINAPI *PFN_NtUserSetShellWindowEx)(HWND, HWND);
typedef BOOL (WINAPI *PFN_NtUserCreateWindowGroup)(ULONG *);
typedef BOOL (WINAPI *PFN_NtUserDeleteWindowGroup)(ULONG);
typedef BOOL (WINAPI *PFN_NtUserSetWindowGroup)(ULONG, HWND, ULONG, ULONG);
typedef BOOL (WINAPI *PFN_NtUserGetWindowGroupId)(HWND, ULONG *);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef void *  (WINAPI *PFN_SetThreadDpiAwarenessContext)(void *);

typedef struct {
    PFN_EnableIAMAccess                      fn_enable_iam;
    PFN_RegisterWindowArrangementCallout     fn_reg_callout;
    PFN_CreateWindowExW                      fn_create_win;
    PFN_DestroyWindow                        fn_destroy_win;
    PFN_SetThreadDpiAwarenessContext         fn_set_dpi;
    const wchar_t                           *class_name;
    HINSTANCE                                hinst;
    uint64_t                                 iam_key;
    volatile int                             failed;
} WorkerCtx;

static DWORD WINAPI iam_worker_proc(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    ctx->failed = 0;
    void *prev_dpi = ctx->fn_set_dpi((void *)(intptr_t)-4);
    HWND w = ctx->fn_create_win(
        0, ctx->class_name, L"iam286_worker_callout", 0, 0, 0, 0, 0,
        HWND_MESSAGE, NULL, ctx->hinst, NULL);
    if (!w) {
        ctx->failed = 1;
        ctx->fn_set_dpi(prev_dpi);
        return 1;
    }
    // Worker enables IAM access via user32!#2510 (by-value key), but is not ptiIAM.
    if (ctx->fn_enable_iam(ctx->iam_key, TRUE) != TRUE) {
        ctx->failed = 2;
    } else {
        SetLastError(0);
        if (ctx->fn_reg_callout(w, TRUE) != FALSE || GetLastError() != ERROR_ACCESS_DENIED) {
            ctx->failed = 3;
        }
        if (ctx->fn_enable_iam(ctx->iam_key, FALSE) != TRUE) {
            ctx->failed = 4;
        }
    }
    ctx->fn_destroy_win(w);
    ctx->fn_set_dpi(prev_dpi);
    return (DWORD)ctx->failed;
}

int main(void) {
    HMODULE k32  = GetModuleHandleA("kernel32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(k32 && w32u && u32);
    CHECK(is_port_builtin(k32) && is_port_builtin(w32u) && is_port_builtin(u32));

    // Resolve all 4 verified -noname USER32 IAM/SWM wrappers strictly by ordinal.
    BIND_ORD(u32, 2509, pAcquireIAMKey, PFN_AcquireIAMKey);
    BIND_ORD(u32, 2510, pEnableIAMAccess, PFN_EnableIAMAccess);
    BIND_ORD(u32, 2564, pRegisterWindowArrangementCallout, PFN_RegisterWindowArrangementCallout);
    BIND_ORD(u32, 2567, pEnableShellWindowManagementBehavior, PFN_EnableShellWindowManagementBehavior);

    // Confirm -noname hygiene: none of these 4 exist in USER32's PE export name table.
    CHECK(GetProcAddress(u32, "AcquireIAMKey") == NULL);
    CHECK(GetProcAddress(u32, "EnableIAMAccess") == NULL);
    CHECK(GetProcAddress(u32, "RegisterWindowArrangementCallout") == NULL);
    CHECK(GetProcAddress(u32, "EnableShellWindowManagementBehavior") == NULL);
    CHECK(GetProcAddress(u32, "NtUserAcquireIAMKey") == NULL);
    CHECK(GetProcAddress(u32, "NtUserEnableIAMAccess") == NULL);

    BIND(w32u, NtUserSetShellWindowEx, PFN_NtUserSetShellWindowEx);
    BIND(w32u, NtUserCreateWindowGroup, PFN_NtUserCreateWindowGroup);
    BIND(w32u, NtUserDeleteWindowGroup, PFN_NtUserDeleteWindowGroup);
    BIND(w32u, NtUserSetWindowGroup, PFN_NtUserSetWindowGroup);
    BIND(w32u, NtUserGetWindowGroupId, PFN_NtUserGetWindowGroupId);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, SetThreadDpiAwarenessContext, PFN_SetThreadDpiAwarenessContext);

    static const wchar_t kClassName[] = L"ZeroIam286Cls";
    HINSTANCE hinst = GetModuleHandleW(NULL);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.lpfnWndProc   = pDefWindowProcW;
    wc.hInstance     = hinst;
    wc.lpszClassName = kClassName;
    CHECK(pRegisterClassExW(&wc) != 0);

    void *saved_dpi = pSetThreadDpiAwarenessContext((void *)(intptr_t)-4); // PerMonitorV2

    HWND shell = pCreateWindowExW(
        0, kClassName, L"shell", WS_POPUP, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND target = pCreateWindowExW(
        0, kClassName, L"target", WS_POPUP, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND callout_pm2 = pCreateWindowExW(
        0, kClassName, L"callout_pm2", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    HWND callout_alt = pCreateWindowExW(
        0, kClassName, L"callout_alt", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    CHECK(shell && target && callout_pm2 && callout_alt);

    pSetThreadDpiAwarenessContext((void *)(intptr_t)-1); // Unaware
    HWND callout_unaware = pCreateWindowExW(
        0, kClassName, L"callout_unaware", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    CHECK(callout_unaware != NULL);
    pSetThreadDpiAwarenessContext((void *)(intptr_t)-4);

    // 1. Pre-shell: every USER32 IAM/SWM ordinal fails closed with ERROR_ACCESS_DENIED.
    uint64_t key = 0xDEADBEEFCAFEBABEull;
    SetLastError(0);
    CHECK(pAcquireIAMKey(&key) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(key == 0xDEADBEEFCAFEBABEull);

    SetLastError(0);
    CHECK(pEnableIAMAccess(key, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0);
    CHECK(pRegisterWindowArrangementCallout(callout_pm2, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0);
    CHECK(pEnableShellWindowManagementBehavior(0x80u, 0x80u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // 2. Register genuine guest shell window -> mints single-use IAM key.
    CHECK(pNtUserSetShellWindowEx(shell, shell) == TRUE);

    // #2509 probes 4-byte alignment and writability without changing LastError or consuming key.
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, 2u * PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_READONLY, &old_prot) == TRUE);

    for (unsigned off = 1u; off <= 3u; ++off) {
        DWORD sentinel = 0x71000000u | off;
        SetLastError(sentinel);
        CHECK(pAcquireIAMKey((uint64_t *)(void *)(pages + off)) == FALSE);
        CHECK(GetLastError() == sentinel);
    }
    SetLastError(0x71000010u);
    CHECK(pAcquireIAMKey(NULL) == FALSE);
    CHECK(GetLastError() == 0x71000010u);

    SetLastError(0x71000020u);
    CHECK(pAcquireIAMKey((uint64_t *)(void *)(pages + PAGE_STRIDE)) == FALSE);
    CHECK(GetLastError() == 0x71000020u);

    SetLastError(0x71000030u);
    CHECK(pAcquireIAMKey((uint64_t *)(void *)(pages + PAGE_STRIDE - 4u)) == FALSE);
    CHECK(GetLastError() == 0x71000030u);

    // Valid 4-byte-aligned output succeeds once, then single-use gate denies re-acquisition.
    uint64_t *aligned_out = (uint64_t *)(void *)(pages + PAGE_STRIDE - 8u);
    SetLastError(0x11223344u);
    CHECK(pAcquireIAMKey(aligned_out) == TRUE);
    CHECK(GetLastError() == 0x11223344u);
    uint64_t iam_key = 0;
    memcpy(&iam_key, aligned_out, sizeof(iam_key));
    CHECK(iam_key != 0ull);

    uint64_t key2 = 0ull;
    SetLastError(0);
    CHECK(pAcquireIAMKey(&key2) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // 3. #2510 EnableIAMAccess (by-value uint64_t key): wrong key, disable-when-absent, enable.
    SetLastError(0);
    CHECK(pEnableIAMAccess(iam_key ^ 1ull, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0x44332211u);
    CHECK(pEnableIAMAccess(iam_key, FALSE) == FALSE);
    CHECK(GetLastError() == 0x44332211u);

    SetLastError(0x55667788u);
    CHECK(pEnableIAMAccess(iam_key, TRUE) == TRUE);
    CHECK(GetLastError() == 0x55667788u);

    // Worker thread uses #2510 by value, confirms IsIAMThread gate on #2564, then revokes.
    WorkerCtx wctx;
    wctx.fn_enable_iam  = pEnableIAMAccess;
    wctx.fn_reg_callout = pRegisterWindowArrangementCallout;
    wctx.fn_create_win  = pCreateWindowExW;
    wctx.fn_destroy_win = pDestroyWindow;
    wctx.fn_set_dpi     = pSetThreadDpiAwarenessContext;
    wctx.class_name     = kClassName;
    wctx.hinst          = hinst;
    wctx.iam_key        = iam_key;
    wctx.failed         = -1;
    HANDLE h_worker = CreateThread(NULL, 0, iam_worker_proc, &wctx, 0, NULL);
    CHECK(h_worker != NULL);
    CHECK(WaitForSingleObject(h_worker, 5000u) == WAIT_OBJECT_0);
    CHECK(CloseHandle(h_worker));
    CHECK(wctx.failed == 0);

    // 4. #2567 requires callout registration first (ERROR_INVALID_STATE).
    SetLastError(0);
    CHECK(pEnableShellWindowManagementBehavior(0x80u, 0x80u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    // 5. #2564 RegisterWindowArrangementCallout validation and positive registration.
    SetLastError(0);
    CHECK(pRegisterWindowArrangementCallout(NULL, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(pRegisterWindowArrangementCallout(shell, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pRegisterWindowArrangementCallout(callout_unaware, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0x33334444u);
    CHECK(pRegisterWindowArrangementCallout(callout_pm2, FALSE) == TRUE);
    CHECK(GetLastError() == 0x33334444u);

    SetLastError(0x10102020u);
    CHECK(pRegisterWindowArrangementCallout(callout_pm2, TRUE) == TRUE);
    CHECK(GetLastError() == 0x10102020u);

    SetLastError(0);
    CHECK(pRegisterWindowArrangementCallout(callout_alt, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ALREADY_REGISTERED);

    SetLastError(0);
    CHECK(pRegisterWindowArrangementCallout(callout_alt, FALSE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // 6. #2567 EnableShellWindowManagementBehavior reserved-bit check + genuine grouping activation.
    SetLastError(0);
    CHECK(pEnableShellWindowManagementBehavior(0x200u, 0x200u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(pEnableShellWindowManagementBehavior(0x80u, 0x80u) == TRUE);

    ULONG gid = 0u;
    CHECK(pNtUserCreateWindowGroup(&gid) == TRUE);
    CHECK(gid != 0u);
    CHECK(pNtUserSetWindowGroup(gid, target, 0u, 1u) == TRUE);
    ULONG queried = 0u;
    CHECK(pNtUserGetWindowGroupId(target, &queried) == TRUE);
    CHECK(queried == gid);
    CHECK(pNtUserDeleteWindowGroup(gid) == TRUE);
    CHECK(pNtUserGetWindowGroupId(target, &queried) == TRUE);
    CHECK(queried == 0u);

    // Disable SWMB_WINDOW_GROUPING (0x80) via #2567 -> group creation returns ERROR_INVALID_STATE.
    CHECK(pEnableShellWindowManagementBehavior(0x80u, 0u) == TRUE);
    ULONG gid2 = 0u;
    SetLastError(0);
    CHECK(pNtUserCreateWindowGroup(&gid2) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    // Unregister callout via #2564, swap to callout_alt, then destroy shell to revoke IAM access.
    CHECK(pRegisterWindowArrangementCallout(callout_pm2, FALSE) == TRUE);
    CHECK(pRegisterWindowArrangementCallout(callout_alt, TRUE) == TRUE);
    CHECK(pEnableShellWindowManagementBehavior(0x80u, 0x80u) == TRUE);
    CHECK(pEnableShellWindowManagementBehavior(0x80u, 0u) == TRUE);

    CHECK(pDestroyWindow(shell) == TRUE);
    SetLastError(0);
    CHECK(pEnableShellWindowManagementBehavior(0x80u, 0x80u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0);
    CHECK(pEnableIAMAccess(iam_key, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(VirtualFree(pages, 0, MEM_RELEASE) == TRUE);
    CHECK(pDestroyWindow(target) == TRUE);
    CHECK(pDestroyWindow(callout_pm2) == TRUE);
    CHECK(pDestroyWindow(callout_alt) == TRUE);
    CHECK(pDestroyWindow(callout_unaware) == TRUE);
    pSetThreadDpiAwarenessContext(saved_dpi);
    CHECK(pUnregisterClassW(kClassName, hinst) == TRUE);

    puts("PASS zero_iam286");
    return 0;
}
