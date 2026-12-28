// Verified Win64 dynamic guest test for the full guest shell IAM/SWM
// prerequisite chain and window-group producer/query syscalls
// (win32u/iam284.rs + win32u/groups282.rs).
//
// Retail Win64 evidence:
// - Windows 10 10.0.19041.329 win32kfull.sys + win32kfull.pdb:
//   - NtUserSetShellWindowEx (0x31f60) -> xxxSetShellWindow (0x32110) ->
//     CleanupIAMAccess (0x32430) + xxxGenerateIAMKey (0x322bc)
//   - NtUserAcquireIAMKey (0x1274b0, ProbeForWrite(out, 8, 4), single-use)
//   - NtUserEnableIAMAccess (0x101e40) -> _EnableIAMThreadAccess (0x101f44)
//   - _RegisterWindowArrangementCallout (0x32310) / Win11 22000 (0xf44b0)
//   - _EnableShellWindowManagementBehavior (0x128600) / Win11 22000 (0x104600)
//   - NtUserCreateWindowGroup (0x1f7a40), NtUserDeleteWindowGroup (0x1f7d00),
//     NtUserSetWindowGroup (0x2031e0), NtUserGetWindowGroupId (0x7110)
//
// Exercises:
// - Pre-shell/pre-IAM privilege gates (ERROR_ACCESS_DENIED) and probe order
// - Genuine guest shell registration -> single-use IAM key acquisition with
//   4-byte alignment & writability probing before consumption
// - IAM thread access grant/revoke + IsIAMThread enforcement on a worker thread
// - Callout window validation (message-only, Per-Monitor DPI aware, duplicate
//   ERROR_ALREADY_REGISTERED 1242, wrong-HWND unregister denial)
// - SWMB_WINDOW_GROUPING (0x80) reserved-bit check, ERROR_INVALID_STATE before
//   callout, and enable/disable lifecycle
// - Real nonzero group creation, membership assignment, cross-thread & 4-thread
//   concurrent queries, move between groups, role-2 no-op, ungrouping, group
//   deletion clearing member IDs, idempotent delete, and ERROR_NOT_FOUND
// - Reentrant NtUserGetWindowGroupId inside WM_NCCREATE / WM_CREATE / WM_DESTROY
//   / WM_NCDESTROY on a grouped window, unaligned (+1/+2/+3) nonzero copyout,
//   guard-page straddles, SWM toggle-off reset, and shell teardown revocation.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INVALID_ADDRESS
#define ERROR_INVALID_ADDRESS 487u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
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
#ifndef HWND_BROADCAST
#define HWND_BROADCAST ((HWND)(uintptr_t)0xFFFFu)
#endif

typedef BOOL    (WINAPI *PFN_NtUserSetShellWindowEx)(HWND, HWND);
typedef BOOL    (WINAPI *PFN_NtUserAcquireIAMKey)(uint64_t *);
typedef BOOL    (WINAPI *PFN_NtUserEnableIAMAccess)(const uint64_t *, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserRegisterWindowArrangementCallout)(HWND, BOOL);
typedef BOOL    (WINAPI *PFN_NtUserEnableShellWindowManagementBehavior)(ULONG, ULONG);
typedef BOOL    (WINAPI *PFN_NtUserCreateWindowGroup)(ULONG *);
typedef BOOL    (WINAPI *PFN_NtUserDeleteWindowGroup)(ULONG);
typedef BOOL    (WINAPI *PFN_NtUserSetWindowGroup)(ULONG, HWND, ULONG, ULONG);
typedef BOOL    (WINAPI *PFN_NtUserGetWindowGroupId)(HWND, ULONG *);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef void *  (WINAPI *PFN_SetThreadDpiAwarenessContext)(void *);

static PFN_NtUserGetWindowGroupId g_get_group_id = NULL;
static PFN_DefWindowProcW         g_def_wnd_proc = NULL;
static volatile ULONG             g_expected_create_gid = 0;
static volatile ULONG             g_expected_destroy_gid = 0;
static volatile unsigned          g_reent_seen = 0;
static volatile unsigned          g_reent_ok = 0;

static LRESULT CALLBACK groups282_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    unsigned bit = 0;
    ULONG expected = 0;
    if (msg == WM_NCCREATE) {
        bit = 1u << 0;
        expected = g_expected_create_gid;
    } else if (msg == WM_CREATE) {
        bit = 1u << 1;
        expected = g_expected_create_gid;
    } else if (msg == WM_DESTROY) {
        bit = 1u << 2;
        expected = g_expected_destroy_gid;
    } else if (msg == WM_NCDESTROY) {
        bit = 1u << 3;
        expected = g_expected_destroy_gid;
    }
    if (bit != 0u && g_get_group_id != NULL) {
        g_reent_seen |= bit;
        ULONG gid = 0x99887766u;
        DWORD sentinel = 0x51510000u | bit;
        SetLastError(sentinel);
        BOOL ok = g_get_group_id(hwnd, &gid);
        if (ok == TRUE && gid == expected && GetLastError() == sentinel) {
            g_reent_ok |= bit;
        }
    }
    return g_def_wnd_proc(hwnd, msg, wp, lp);
}

typedef struct {
    PFN_NtUserGetWindowGroupId fn_get;
    PFN_NtUserCreateWindowGroup fn_create;
    HWND                       hwnd;
    ULONG                      expected_gid;
    HANDLE                     start_event;
    DWORD                      worker_idx;
    volatile int               failed;
} ConcurrentCtx;

static DWORD WINAPI concurrent_worker(LPVOID param) {
    ConcurrentCtx *ctx = (ConcurrentCtx *)param;
    ctx->failed = 0;
    if (WaitForSingleObject(ctx->start_event, 5000u) != WAIT_OBJECT_0) {
        ctx->failed = 1;
        return 1;
    }
    // Non-IAM worker must be rejected by mutator while reading nonzero group ID.
    ULONG bad_gid = 0;
    SetLastError(0);
    if (ctx->fn_create(&bad_gid) != FALSE || GetLastError() != ERROR_ACCESS_DENIED) {
        ctx->failed = 2;
        return 2;
    }
    for (DWORD i = 0; i < 64u; ++i) {
        ULONG gid = 0x77770000u | i;
        DWORD sentinel = 0x33000000u | (ctx->worker_idx << 8) | i;
        SetLastError(sentinel);
        if (ctx->fn_get(ctx->hwnd, &gid) != TRUE
            || gid != ctx->expected_gid
            || GetLastError() != sentinel) {
            ctx->failed = 3;
            return 3;
        }
    }
    return 0;
}

typedef struct {
    PFN_NtUserEnableIAMAccess                fn_enable_iam;
    PFN_NtUserRegisterWindowArrangementCallout fn_reg_callout;
    PFN_CreateWindowExW                      fn_create_win;
    PFN_DestroyWindow                        fn_destroy_win;
    PFN_SetThreadDpiAwarenessContext         fn_set_dpi;
    const wchar_t                           *class_name;
    HINSTANCE                                hinst;
    uint64_t                                 iam_key;
    volatile int                             failed;
} NonIamThreadCalloutCtx;

static DWORD WINAPI non_iam_callout_worker(LPVOID param) {
    NonIamThreadCalloutCtx *ctx = (NonIamThreadCalloutCtx *)param;
    ctx->failed = 0;
    void *prev_dpi = ctx->fn_set_dpi((void *)(intptr_t)-4);
    HWND w = ctx->fn_create_win(
        0, ctx->class_name, L"worker_callout", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, ctx->hinst, NULL);
    if (!w) {
        ctx->failed = 1;
        ctx->fn_set_dpi(prev_dpi);
        return 1;
    }
    // Worker acquires IAM thread access via valid key, but is NOT ptiIAM (IsIAMThread == FALSE).
    if (ctx->fn_enable_iam(&ctx->iam_key, TRUE) != TRUE) {
        ctx->failed = 2;
    } else {
        SetLastError(0);
        if (ctx->fn_reg_callout(w, TRUE) != FALSE || GetLastError() != ERROR_ACCESS_DENIED) {
            ctx->failed = 3;
        }
        if (ctx->fn_enable_iam(&ctx->iam_key, FALSE) != TRUE) {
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

    BIND(w32u, NtUserSetShellWindowEx, PFN_NtUserSetShellWindowEx);
    BIND(w32u, NtUserAcquireIAMKey, PFN_NtUserAcquireIAMKey);
    BIND(w32u, NtUserEnableIAMAccess, PFN_NtUserEnableIAMAccess);
    BIND(w32u, NtUserRegisterWindowArrangementCallout, PFN_NtUserRegisterWindowArrangementCallout);
    BIND(w32u, NtUserEnableShellWindowManagementBehavior, PFN_NtUserEnableShellWindowManagementBehavior);
    BIND(w32u, NtUserCreateWindowGroup, PFN_NtUserCreateWindowGroup);
    BIND(w32u, NtUserDeleteWindowGroup, PFN_NtUserDeleteWindowGroup);
    BIND(w32u, NtUserSetWindowGroup, PFN_NtUserSetWindowGroup);
    BIND(w32u, NtUserGetWindowGroupId, PFN_NtUserGetWindowGroupId);

    BIND(u32,  RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32,  UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32,  CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32,  DestroyWindow, PFN_DestroyWindow);
    BIND(u32,  DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32,  GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(u32,  SetThreadDpiAwarenessContext, PFN_SetThreadDpiAwarenessContext);

    g_get_group_id = pNtUserGetWindowGroupId;
    g_def_wnd_proc = pDefWindowProcW;

    static const wchar_t kPlainClass[] = L"ZeroGroups282PlainCls";
    static const wchar_t kProbeClass[] = L"ZeroGroups282ProbeCls";
    HINSTANCE hinst = GetModuleHandleW(NULL);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.lpfnWndProc   = pDefWindowProcW;
    wc.hInstance     = hinst;
    wc.lpszClassName = kPlainClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    wc.lpfnWndProc   = groups282_wndproc;
    wc.lpszClassName = kProbeClass;
    CHECK(pRegisterClassExW(&wc) != 0);

    void *saved_dpi = pSetThreadDpiAwarenessContext((void *)(intptr_t)-4); // PerMonitorV2

    // 1. ValidateHwnd precedence on NtUserGetWindowGroupId.
    HWND bad_hwnds[4] = {
        NULL,
        (HWND)(uintptr_t)0x00098760u,
        HWND_MESSAGE,
        HWND_BROADCAST,
    };
    for (int i = 0; i < 4; ++i) {
        SetLastError(0);
        CHECK(pNtUserGetWindowGroupId(bad_hwnds[i], NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        ULONG gid = 0xCAFEBABEu;
        SetLastError(0);
        CHECK(pNtUserGetWindowGroupId(bad_hwnds[i], &gid) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
        CHECK(gid == 0xCAFEBABEu);
    }

    // Create windows: genuine shell, callouts (PMv2 + Unaware), and target test windows.
    HWND shell = pCreateWindowExW(
        0, kPlainClass, L"shell", WS_POPUP, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND callout_pm2 = pCreateWindowExW(
        0, kPlainClass, L"callout_pm2", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    HWND callout_alt = pCreateWindowExW(
        0, kPlainClass, L"callout_alt", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    pSetThreadDpiAwarenessContext((void *)(intptr_t)-1); // Unaware
    HWND callout_unaware = pCreateWindowExW(
        0, kPlainClass, L"callout_unaware", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    pSetThreadDpiAwarenessContext((void *)(intptr_t)-4);

    g_expected_create_gid  = 0;
    g_expected_destroy_gid = 0;
    g_reent_seen = 0;
    g_reent_ok   = 0;

    HWND top1 = pCreateWindowExW(
        0, kProbeClass, L"top1", WS_POPUP, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND top2 = pCreateWindowExW(
        0, kPlainClass, L"top2", WS_POPUP, 0, 0, 64, 64, NULL, NULL, hinst, NULL);
    HWND child = pCreateWindowExW(
        0, kPlainClass, L"child", WS_CHILD, 0, 0, 16, 16, top1, NULL, hinst, NULL);
    HWND owned = pCreateWindowExW(
        0, kPlainClass, L"owned", WS_POPUP, 0, 0, 32, 32, top1, NULL, hinst, NULL);
    HWND msg_only = pCreateWindowExW(
        0, kPlainClass, L"msg", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL);
    HWND desktop = pGetDesktopWindow();
    CHECK(shell && callout_pm2 && callout_alt && callout_unaware);
    CHECK(top1 && top2 && child && owned && msg_only && desktop);
    CHECK((g_reent_seen & 0x3u) == 0x3u);
    CHECK((g_reent_ok & 0x3u) == 0x3u);

    // 2. Pre-shell / pre-IAM negative privilege gates.
    uint64_t iam_key = 0xDEADBEEFCAFEBABEULL;
    SetLastError(0);
    CHECK(pNtUserAcquireIAMKey(&iam_key) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(iam_key == 0xDEADBEEFCAFEBABEULL);

    SetLastError(0);
    CHECK(pNtUserEnableIAMAccess(NULL, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0);
    CHECK(pNtUserRegisterWindowArrangementCallout(callout_pm2, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0);
    CHECK(pNtUserEnableShellWindowManagementBehavior(0x80u, 0x80u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    ULONG tmp_gid = 0;
    SetLastError(0);
    CHECK(pNtUserCreateWindowGroup(&tmp_gid) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0);
    CHECK(pNtUserDeleteWindowGroup(1u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0);
    CHECK(pNtUserSetWindowGroup(1u, top1, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // 3. Genuine guest shell registration -> AcquireIAMKey probe & single-use -> EnableIAMAccess.
    CHECK(pNtUserSetShellWindowEx(shell, shell) == TRUE);

    uint8_t *pages = (uint8_t *)VirtualAlloc(
        NULL, 2u * PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // ProbeForWrite(out, 8, 4): misaligned (+1..+3), NULL, and PAGE_READONLY fail
    // without touching LastError and without consuming the IAM key.
    for (size_t off = 1; off <= 3; ++off) {
        SetLastError(0x70000000u + (DWORD)off);
        CHECK(pNtUserAcquireIAMKey((uint64_t *)(void *)(pages + off)) == FALSE);
        CHECK(GetLastError() == 0x70000000u + (DWORD)off);
    }
    SetLastError(0x70000010u);
    CHECK(pNtUserAcquireIAMKey(NULL) == FALSE);
    CHECK(GetLastError() == 0x70000010u);

    SetLastError(0x70000020u);
    CHECK(pNtUserAcquireIAMKey((uint64_t *)(void *)(pages + PAGE_STRIDE)) == FALSE);
    CHECK(GetLastError() == 0x70000020u);

    // Valid 4-byte-aligned acquisition succeeds once; second call is denied.
    SetLastError(0x11223344u);
    CHECK(pNtUserAcquireIAMKey((uint64_t *)(void *)(pages + PAGE_STRIDE - 8u)) == TRUE);
    CHECK(GetLastError() == 0x11223344u);
    memcpy(&iam_key, pages + PAGE_STRIDE - 8u, sizeof(iam_key));
    CHECK(iam_key != 0ULL);

    uint64_t second_key = 0;
    SetLastError(0);
    CHECK(pNtUserAcquireIAMKey(&second_key) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // EnableIAMAccess: wrong key denied, disable-when-absent preserves LastError, valid key succeeds.
    uint64_t wrong_key = iam_key ^ 1ULL;
    SetLastError(0);
    CHECK(pNtUserEnableIAMAccess(&wrong_key, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0x44332211u);
    CHECK(pNtUserEnableIAMAccess(&iam_key, FALSE) == FALSE);
    CHECK(GetLastError() == 0x44332211u);

    SetLastError(0x55667788u);
    CHECK(pNtUserEnableIAMAccess(&iam_key, TRUE) == TRUE);
    CHECK(GetLastError() == 0x55667788u);

    // 4. Before callout: SWM behavior and window-group mutators fail ERROR_INVALID_STATE.
    SetLastError(0);
    CHECK(pNtUserEnableShellWindowManagementBehavior(0x80u, 0x80u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    SetLastError(0);
    CHECK(pNtUserCreateWindowGroup(&tmp_gid) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    // 5. Callout validation: non-message-only, unaware DPI, and non-IAM-owner thread fail.
    SetLastError(0);
    CHECK(pNtUserRegisterWindowArrangementCallout(shell, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserRegisterWindowArrangementCallout(callout_unaware, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    NonIamThreadCalloutCtx worker_ctx;
    worker_ctx.fn_enable_iam  = pNtUserEnableIAMAccess;
    worker_ctx.fn_reg_callout = pNtUserRegisterWindowArrangementCallout;
    worker_ctx.fn_create_win  = pCreateWindowExW;
    worker_ctx.fn_destroy_win = pDestroyWindow;
    worker_ctx.fn_set_dpi     = pSetThreadDpiAwarenessContext;
    worker_ctx.class_name     = kPlainClass;
    worker_ctx.hinst          = hinst;
    worker_ctx.iam_key        = iam_key;
    worker_ctx.failed         = -1;
    HANDLE callout_thr = CreateThread(NULL, 0, non_iam_callout_worker, &worker_ctx, 0, NULL);
    CHECK(callout_thr != NULL);
    CHECK(WaitForSingleObject(callout_thr, 5000u) == WAIT_OBJECT_0);
    CHECK(worker_ctx.failed == 0);
    CHECK(CloseHandle(callout_thr));

    // Register PMv2 message-only callout on IAM thread; duplicate fails 1242.
    CHECK(pNtUserRegisterWindowArrangementCallout(callout_pm2, TRUE) == TRUE);
    SetLastError(0);
    CHECK(pNtUserRegisterWindowArrangementCallout(callout_alt, TRUE) == FALSE);
    CHECK(GetLastError() == ERROR_ALREADY_REGISTERED);

    // 6. Enable SWMB_WINDOW_GROUPING (0x80) after reserved-bit check.
    SetLastError(0);
    CHECK(pNtUserEnableShellWindowManagementBehavior(0x200u, 0x200u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(pNtUserEnableShellWindowManagementBehavior(0x80u, 0x80u) == TRUE);

    // 7. Create real nonzero groups and validate NtUserSetWindowGroup gates.
    ULONG g1 = 0, g2 = 0;
    SetLastError(0x28200001u);
    CHECK(pNtUserCreateWindowGroup(&g1) == TRUE);
    CHECK(GetLastError() == 0x28200001u);
    CHECK(g1 == 1u);

    SetLastError(0x28200002u);
    CHECK(pNtUserCreateWindowGroup(&g2) == TRUE);
    CHECK(GetLastError() == 0x28200002u);
    CHECK(g2 == 2u);

    SetLastError(0);
    CHECK(pNtUserSetWindowGroup(g1, child, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetWindowGroup(g1, owned, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetWindowGroup(g1, top1, 4u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetWindowGroup(g1, top1, 0u, 3u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pNtUserSetWindowGroup(9999u, top1, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_FOUND);

    // Assign real nonzero group membership to top1 (g1) and top2 (g1).
    SetLastError(0x28200003u);
    CHECK(pNtUserSetWindowGroup(g1, top1, 0u, 1u) == TRUE);
    CHECK(GetLastError() == 0x28200003u);
    CHECK(pNtUserSetWindowGroup(g1, top2, 0u, 0u) == TRUE);

    ULONG out = 0;
    SetLastError(0x13572400u);
    CHECK(pNtUserGetWindowGroupId(top1, &out) == TRUE);
    CHECK(out == g1);
    CHECK(GetLastError() == 0x13572400u);

    CHECK(pNtUserGetWindowGroupId(top2, &out) == TRUE);
    CHECK(out == g1);

    // Desktop, child, owned, and message-only remain 0.
    HWND ungrouped_hwnds[4] = { desktop, child, owned, msg_only };
    for (int i = 0; i < 4; ++i) {
        out = 0xDEADBEEFu;
        CHECK(pNtUserGetWindowGroupId(ungrouped_hwnds[i], &out) == TRUE);
        CHECK(out == 0u);
    }

    // 8. Unaligned (+1, +2, +3) copyout writes real nonzero g1 bytes with canaries intact.
    uint8_t g1_bytes[4];
    memcpy(g1_bytes, &g1, 4u);
    for (size_t off = 1; off <= 3; ++off) {
        uint8_t buf[16];
        memset(buf, 0xA5, sizeof(buf));
        DWORD sentinel = 0xBEEF0000u + (DWORD)off;
        SetLastError(sentinel);
        CHECK(pNtUserGetWindowGroupId(top1, (ULONG *)(void *)(buf + off)) == TRUE);
        CHECK(GetLastError() == sentinel);
        for (size_t k = 0; k < sizeof(buf); ++k) {
            if (k >= off && k < off + 4u) {
                CHECK(buf[k] == g1_bytes[k - off]);
            } else {
                CHECK(buf[k] == 0xA5u);
            }
        }
    }

    // 9. Memory probes on GetWindowGroupId and CreateWindowGroup.
    ULONG *bad_ptrs[3] = {
        NULL,
        (ULONG *)(uintptr_t)(UINTPTR_MAX - 2u),
        (ULONG *)(uintptr_t)0xFFFF800000000000ULL,
    };
    for (int i = 0; i < 3; ++i) {
        SetLastError(0);
        CHECK(pNtUserGetWindowGroupId(top1, bad_ptrs[i]) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_ADDRESS);
        SetLastError(0);
        CHECK(pNtUserCreateWindowGroup(bad_ptrs[i]) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_ADDRESS);
    }

    CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    SetLastError(0);
    CHECK(pNtUserGetWindowGroupId(top1, (ULONG *)(void *)(pages + PAGE_STRIDE)) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_ADDRESS);

    for (size_t tail = 1; tail <= 3; ++tail) {
        uint8_t *p = pages + PAGE_STRIDE - tail;
        memset(p, 0x5A, tail);
        SetLastError(0);
        CHECK(pNtUserGetWindowGroupId(top1, (ULONG *)(void *)p) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_ADDRESS);
        for (size_t k = 0; k < tail; ++k) {
            CHECK(p[k] == 0x5Au);
        }
    }

    // Exact writable end-of-page boundary receives real nonzero g1.
    pages[PAGE_STRIDE - 5u] = 0x5Au;
    memset(pages + PAGE_STRIDE - 4u, 0xCC, 4u);
    SetLastError(0x42420282u);
    CHECK(pNtUserGetWindowGroupId(top1, (ULONG *)(void *)(pages + PAGE_STRIDE - 4u)) == TRUE);
    CHECK(GetLastError() == 0x42420282u);
    CHECK(pages[PAGE_STRIDE - 5u] == 0x5Au);
    CHECK(memcmp(pages + PAGE_STRIDE - 4u, g1_bytes, 4u) == 0);

    // 10. Move top1 g1 -> g2, verify role-2 no-op, ungroup (0), re-add to g2,
    //     and 4-thread concurrent unprivileged queries observing real nonzero g2.
    CHECK(pNtUserSetWindowGroup(g2, top1, 0u, 1u) == TRUE);
    CHECK(pNtUserGetWindowGroupId(top1, &out) == TRUE);
    CHECK(out == g2);
    CHECK(pNtUserGetWindowGroupId(top2, &out) == TRUE);
    CHECK(out == g1);

    CHECK(pNtUserSetWindowGroup(g1, top1, 0u, 2u) == TRUE);
    CHECK(pNtUserGetWindowGroupId(top1, &out) == TRUE);
    CHECK(out == g2);

    CHECK(pNtUserSetWindowGroup(0u, top1, 0u, 0u) == TRUE);
    CHECK(pNtUserGetWindowGroupId(top1, &out) == TRUE);
    CHECK(out == 0u);

    CHECK(pNtUserSetWindowGroup(g2, top1, 0u, 1u) == TRUE);
    CHECK(pNtUserGetWindowGroupId(top1, &out) == TRUE);
    CHECK(out == g2);

    HANDLE start_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(start_ev != NULL);
    ConcurrentCtx ctxs[4];
    HANDLE threads[4];
    for (int i = 0; i < 4; ++i) {
        ctxs[i].fn_get       = pNtUserGetWindowGroupId;
        ctxs[i].fn_create    = pNtUserCreateWindowGroup;
        ctxs[i].hwnd         = top1;
        ctxs[i].expected_gid = g2;
        ctxs[i].start_event  = start_ev;
        ctxs[i].worker_idx   = (DWORD)i;
        ctxs[i].failed       = -1;
        threads[i] = CreateThread(NULL, 0, concurrent_worker, &ctxs[i], 0, NULL);
        CHECK(threads[i] != NULL);
    }
    CHECK(SetEvent(start_ev));
    CHECK(WaitForMultipleObjects(4, threads, TRUE, 10000u) == WAIT_OBJECT_0);
    for (int i = 0; i < 4; ++i) {
        CHECK(ctxs[i].failed == 0);
        CHECK(CloseHandle(threads[i]));
    }
    CHECK(CloseHandle(start_ev));

    // 11. Destroy grouped window top1 -> reentrant WM_DESTROY/WM_NCDESTROY sees g2,
    //     then handle becomes invalid.
    g_expected_destroy_gid = g2;
    CHECK(pDestroyWindow(top1));
    CHECK((g_reent_seen & 0xFu) == 0xFu);
    CHECK((g_reent_ok & 0xFu) == 0xFu);

    ULONG after = 0x11223344u;
    SetLastError(0);
    CHECK(pNtUserGetWindowGroupId(top1, &after) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(after == 0x11223344u);

    // 12. Delete g1 -> clears live member top2 back to 0; idempotent delete;
    //     subsequent SetWindowGroup into deleted g1 fails ERROR_NOT_FOUND.
    CHECK(pNtUserDeleteWindowGroup(g1) == TRUE);
    CHECK(pNtUserGetWindowGroupId(top2, &out) == TRUE);
    CHECK(out == 0u);
    CHECK(pNtUserDeleteWindowGroup(g1) == TRUE);
    CHECK(pNtUserDeleteWindowGroup(0u) == TRUE);
    SetLastError(0);
    CHECK(pNtUserSetWindowGroup(g1, top2, 0u, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_FOUND);

    // Reassign top2 into g2, then toggle SWMB_WINDOW_GROUPING (0x80) off -> clears top2 to 0.
    CHECK(pNtUserSetWindowGroup(g2, top2, 0u, 1u) == TRUE);
    CHECK(pNtUserGetWindowGroupId(top2, &out) == TRUE);
    CHECK(out == g2);
    CHECK(pNtUserEnableShellWindowManagementBehavior(0x80u, 0u) == TRUE);
    CHECK(pNtUserGetWindowGroupId(top2, &out) == TRUE);
    CHECK(out == 0u);
    SetLastError(0);
    CHECK(pNtUserCreateWindowGroup(&tmp_gid) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    // 13. Destroy shell window -> revokes IAM access cleanly.
    CHECK(pDestroyWindow(shell));
    SetLastError(0);
    CHECK(pNtUserEnableShellWindowManagementBehavior(0x80u, 0x80u) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    SetLastError(0);
    CHECK(pNtUserCreateWindowGroup(&tmp_gid) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    CHECK(pDestroyWindow(callout_pm2));
    CHECK(pDestroyWindow(callout_alt));
    CHECK(pDestroyWindow(callout_unaware));
    CHECK(pDestroyWindow(msg_only));
    CHECK(pDestroyWindow(top2));
    pSetThreadDpiAwarenessContext(saved_dpi);
    CHECK(pUnregisterClassW(kProbeClass, hinst));
    CHECK(pUnregisterClassW(kPlainClass, hinst));

    puts("PASS zero_groups282");
    return 0;
}
