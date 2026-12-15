// Verified Win64 dynamic guest test for Windows 11 activation-object syscalls
// and user32 -noname ordinal forwards (win32u/act298.rs):
//   - win32u!NtUserCreateActivationObject                        (user32!#2633 -noname)
//   - win32u!NtUserConfigureActivationObject                     (user32!#2647 -noname)
//   - win32u!NtUserDestroyActivationObject                       (user32!#2648 -noname)
//   - win32u!NtUserSetForegroundRedirectionForActivationObject
//
// Retail Win64 evidence:
// - Windows 11 10.0.26100.863 win32kbase.sys + win32kbase.pdb (6D76500C9E5AA59812CC93815DB95EA2):
//   - NtUserCreateActivationObject (0x10300): (HWND, const uint64_t *, LUID *) -> BOOL.
//     NULL/invalid/other-thread HWND -> FALSE + ERROR_INVALID_PARAMETER (87); bad cookie or
//     out_luid pointer -> FALSE + ERROR_NOACCESS (998); valid -> initial state = 0x1, TRUE
//     preserving LastError.
//   - NtUserConfigureActivationObject (0x1463c0): (const LUID *, UINT32 reason, UINT32 behavior,
//     UINT32 mask, UINT32 value) -> BOOL. Bad LUID ptr -> FALSE + ERROR_INVALID_PARAMETER (87);
//     reason == 1 -> IsCurrentProcessDwm() -> FALSE + ERROR_ACCESS_DENIED (5);
//     reason == 0, behavior == 1 -> QueryActivationObjectData + owner PID + live window +
//     CheckProcessForeground; reason/behavior out of range -> ERROR_INVALID_PARAMETER (87);
//     absent LUID (behavior == 0) -> ERROR_NOT_FOUND (1168); non-activatable or already-foreground
//     redirect target -> STATUS_INVALID_STATE_TRANSITION -> ERROR_INVALID_STATE (5023).
//     Foreground change calls ~ForegroundChangeTracker -> CCursorClip::ClearClip() and
//     activates/deactivates the guest window when behavior == 0 (quiet when behavior == 1).
//   - NtUserDestroyActivationObject (0x146110): (const LUID *) -> BOOL. Bad ptr -> FALSE +
//     ERROR_INVALID_PARAMETER (87); absent LUID -> TRUE preserving LastError; wrong thread ->
//     FALSE + ERROR_ACCESS_DENIED (5); foreground AO -> zaps foreground & clears ClipCursor.
//   - NtUserSetForegroundRedirectionForActivationObject (0x1d64c0): (const LUID *, const LUID *)
//     -> BOOL. Bad ptr -> ERROR_INVALID_PARAMETER (87); absent src -> ERROR_NOT_FOUND (1168);
//     zero dst clears redirect; absent non-zero dst -> ERROR_INVALID_PARAMETER (87); live
//     foreground src + activatable dst immediately hands off foreground.
// - Retail user32.dll (10.0.10240 / 10.0.26100.712 / 10.0.28000.1516): #2633, #2647, #2648 are
//   strictly -noname with zero historical reuse; ord #2328 is NOT assigned (reused from
//   10.0.10240 SetWindowCompositionAttribute).
// - zero_query358 covers the Windows 10 query. Both group operations always
//   return FALSE on 19041.1526 and were removed in Windows 11.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress((mod), MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif
#ifndef ERROR_INVALID_STATE
#define ERROR_INVALID_STATE 5023u
#endif

#ifndef WM_ACTIVATE
#define WM_ACTIVATE 0x0006u
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif

#define ACT_STATE_ACTIVATABLE          0x1u
#define ACT_STATE_NO_SYSTEM_ACTIVATION 0x2u
#define ACT_STATE_FOREGROUND           0x4u

#define ACT_REASON_SYSTEM 0u
#define ACT_REASON_INPUT  1u
#define ACT_BEHAVIOR_DEFAULT 0u
#define ACT_BEHAVIOR_QUIET   1u
#define PAGE_STRIDE 0x4000u

static BOOL wait_with_sent(HANDLE event) {
    DWORD start = GetTickCount();
    do {
        DWORD w = WaitForSingleObject(event, 5);
        if (w != WAIT_TIMEOUT) return w == WAIT_OBJECT_0;
        MSG msg;
        PeekMessageW(&msg, NULL, 0, 0, PM_NOREMOVE);
    } while (GetTickCount() - start < 5000u);
    return FALSE;
}

typedef struct {
    DWORD LowPart;
    LONG HighPart;
} ActLuid;
_Static_assert(sizeof(ActLuid) == 8, "Win64 LUID size");

typedef BOOL    (WINAPI *PFN_CreateAO)(HWND, const uint64_t *, ActLuid *);
typedef BOOL    (WINAPI *PFN_ConfigureAO)(const ActLuid *, UINT32, UINT32, UINT32, UINT32);
typedef BOOL    (WINAPI *PFN_DestroyAO)(const ActLuid *);
typedef BOOL    (WINAPI *PFN_SetFgRedirAO)(const ActLuid *, const ActLuid *);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *PFN_GetForegroundWindow)(void);
typedef HWND    (WINAPI *PFN_GetActiveWindow)(void);
typedef HWND    (WINAPI *PFN_GetFocus)(void);
typedef BOOL    (WINAPI *PFN_ClipCursor)(const RECT *);
typedef BOOL    (WINAPI *PFN_GetClipCursor)(RECT *);

static PFN_DefWindowProcW g_def_wndproc = NULL;
static PFN_DestroyWindow g_destroy_window = NULL;
static PFN_DestroyAO g_destroy_ao = NULL;
static PFN_ConfigureAO g_configure_ao = NULL;

static volatile LONG g_activate_events = 0;
static HWND g_last_activated = NULL;
static HWND g_last_deactivated = NULL;

// Reentrant callback triggers
static volatile LONG g_mode_on_inactivate = 0; // 1 = destroy doomed target, 2 = redirect to third AO
static HWND g_doomed_hwnd = NULL;
static ActLuid g_doomed_luid;
static ActLuid g_reentrant_luid;

static LRESULT CALLBACK act298_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_ACTIVATE) {
        InterlockedIncrement(&g_activate_events);
        if ((wp & 0xFFFFu) == 0u) {
            g_last_deactivated = hwnd;
            LONG mode = InterlockedExchange(&g_mode_on_inactivate, 0);
            if (mode == 1) {
                if (g_doomed_hwnd != NULL) {
                    g_destroy_window(g_doomed_hwnd);
                }
                g_destroy_ao(&g_doomed_luid);
            } else if (mode == 2) {
                g_configure_ao(&g_reentrant_luid, ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
                               ACT_STATE_FOREGROUND, ACT_STATE_FOREGROUND);
            }
        } else {
            g_last_activated = hwnd;
        }
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static int rect_eq(const RECT *a, const RECT *b) {
    return a->left == b->left && a->top == b->top && a->right == b->right && a->bottom == b->bottom;
}

static int luid_nonzero(const ActLuid *l) {
    return l->LowPart != 0u || l->HighPart != 0;
}

static int luid_eq(const ActLuid *a, const ActLuid *b) {
    return a->LowPart == b->LowPart && a->HighPart == b->HighPart;
}

typedef struct {
    PFN_CreateWindowExW pCreateWindowExW;
    PFN_DestroyWindow pDestroyWindow;
    PFN_CreateAO pCreateAO;
    PFN_ConfigureAO pConfigureAO;
    LPCWSTR class_name;
    HINSTANCE hinst;
    HANDLE ev_ready;
    HANDLE ev_exit;
    HWND worker_hwnd;
    ActLuid worker_luid;
    int ok;
} WorkerCtx;

static DWORD WINAPI worker_thread_proc(LPVOID param) {
    WorkerCtx *ctx = (WorkerCtx *)param;
    ctx->worker_hwnd = ctx->pCreateWindowExW(
        0, ctx->class_name, NULL, WS_POPUP | WS_VISIBLE,
        80, 80, 120, 100, NULL, NULL, ctx->hinst, NULL);
    if (ctx->worker_hwnd == NULL) {
        SetEvent(ctx->ev_ready);
        return 1;
    }
    uint64_t cookie = 0xCAFEBABE2980ULL;
    if (!ctx->pCreateAO(ctx->worker_hwnd, &cookie, &ctx->worker_luid) ||
        !luid_nonzero(&ctx->worker_luid)) {
        SetEvent(ctx->ev_ready);
        return 2;
    }
    if (!ctx->pConfigureAO(&ctx->worker_luid, ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
                           ACT_STATE_FOREGROUND, ACT_STATE_FOREGROUND)) {
        SetEvent(ctx->ev_ready);
        return 3;
    }
    ctx->ok = 1;
    SetEvent(ctx->ev_ready);
    WaitForSingleObject(ctx->ev_exit, 10000);
    // Intentionally exit WITHOUT calling NtUserDestroyActivationObject so
    // detach_queue -> retire_activation_thread tears down worker_luid and zaps foreground.
    ctx->pDestroyWindow(ctx->worker_hwnd);
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32 = LoadLibraryA("user32.dll");
    CHECK(w32u != NULL && u32 != NULL);

    BIND(w32u, NtUserCreateActivationObject, PFN_CreateAO);
    BIND(w32u, NtUserConfigureActivationObject, PFN_ConfigureAO);
    BIND(w32u, NtUserDestroyActivationObject, PFN_DestroyAO);
    BIND(w32u, NtUserSetForegroundRedirectionForActivationObject, PFN_SetFgRedirAO);

    // Strictly -noname user32 ordinals (#2633, #2647, #2648); zero historical reuse.
    BIND_ORD(u32, 2633, pOrd2633CreateAO, PFN_CreateAO);
    BIND_ORD(u32, 2647, pOrd2647ConfigureAO, PFN_ConfigureAO);
    BIND_ORD(u32, 2648, pOrd2648DestroyAO, PFN_DestroyAO);
    CHECK(GetProcAddress(u32, "CreateActivationObject") == NULL);
    CHECK(GetProcAddress(u32, "ConfigureActivationObject") == NULL);
    CHECK(GetProcAddress(u32, "DestroyActivationObject") == NULL);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, GetForegroundWindow, PFN_GetForegroundWindow);
    BIND(u32, GetActiveWindow, PFN_GetActiveWindow);
    BIND(u32, GetFocus, PFN_GetFocus);
    BIND(u32, ClipCursor, PFN_ClipCursor);
    BIND(u32, GetClipCursor, PFN_GetClipCursor);

    g_def_wndproc = pDefWindowProcW;
    g_destroy_window = pDestroyWindow;
    g_destroy_ao = pNtUserDestroyActivationObject;
    g_configure_ao = pNtUserConfigureActivationObject;

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = act298_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroAct298Class";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND winA = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
        40, 40, 160, 120, NULL, NULL, wc.hInstance, NULL);
    HWND winB = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
        60, 60, 160, 120, NULL, NULL, wc.hInstance, NULL);
    HWND winC = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
        80, 80, 160, 120, NULL, NULL, wc.hInstance, NULL);
    CHECK(winA != NULL && winB != NULL && winC != NULL);

    // =========================================================================
    // 1. Checked unaligned memory, guard pages, and pointer/parameter contracts.
    // =========================================================================
    {
        unsigned char *pages = (unsigned char *)VirtualAlloc(
            NULL, 2u * PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pages != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

        unsigned char *ro_page = (unsigned char *)VirtualAlloc(
            NULL, 4096u, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
        CHECK(ro_page != NULL);

        uint64_t cookie = 0x1122334455667788ULL;
        ActLuid tmp = { 0u, 0 };

        // Create: NULL/invalid HWND -> ERROR_INVALID_PARAMETER (87).
        SetLastError(0);
        CHECK(!pNtUserCreateActivationObject(NULL, &cookie, &tmp));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(!pOrd2633CreateAO((HWND)(uintptr_t)0x12345678u, &cookie, &tmp));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        // Create: NULL / NOACCESS / straddling cookie -> ERROR_NOACCESS (998).
        SetLastError(0);
        CHECK(!pNtUserCreateActivationObject(winA, NULL, &tmp));
        CHECK(GetLastError() == ERROR_NOACCESS);

        SetLastError(0);
        CHECK(!pNtUserCreateActivationObject(winA, (const uint64_t *)(pages + PAGE_STRIDE), &tmp));
        CHECK(GetLastError() == ERROR_NOACCESS);

        SetLastError(0);
        CHECK(!pNtUserCreateActivationObject(winA, (const uint64_t *)(pages + PAGE_STRIDE - 4), &tmp));
        CHECK(GetLastError() == ERROR_NOACCESS);

        // Create: NULL / READONLY / straddling out_luid -> ERROR_NOACCESS (998).
        SetLastError(0);
        CHECK(!pNtUserCreateActivationObject(winA, &cookie, NULL));
        CHECK(GetLastError() == ERROR_NOACCESS);

        SetLastError(0);
        CHECK(!pNtUserCreateActivationObject(winA, &cookie, (ActLuid *)ro_page));
        CHECK(GetLastError() == ERROR_NOACCESS);

        SetLastError(0);
        CHECK(!pNtUserCreateActivationObject(winA, &cookie, (ActLuid *)(pages + PAGE_STRIDE - 4)));
        CHECK(GetLastError() == ERROR_NOACCESS);

        // Configure / Destroy / SetForegroundRedirection bad/straddling LUID -> ERROR_INVALID_PARAMETER (87).
        SetLastError(0);
        CHECK(!pNtUserConfigureActivationObject(NULL, 0u, 0u, 4u, 4u));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(!pOrd2647ConfigureAO((const ActLuid *)(pages + PAGE_STRIDE - 4), 0u, 0u, 4u, 4u));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(!pNtUserDestroyActivationObject(NULL));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(!pOrd2648DestroyAO((const ActLuid *)(pages + PAGE_STRIDE - 4)));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(!pNtUserSetForegroundRedirectionForActivationObject(NULL, &tmp));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(!pNtUserSetForegroundRedirectionForActivationObject(&tmp, (const ActLuid *)(pages + PAGE_STRIDE - 4)));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
        CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    }

    // =========================================================================
    // 2. Positive creation (unaligned), parameter gates, and guest foreground /
    //    ClipCursor / WM_ACTIVATE / redirection / quiet handoff paths.
    // =========================================================================
    unsigned char raw_cookie[16];
    unsigned char raw_luidA[16];
    unsigned char raw_luidB[16];
    unsigned char raw_luidC[16];
    memset(raw_cookie, 0xCC, sizeof(raw_cookie));
    memset(raw_luidA, 0xAA, sizeof(raw_luidA));
    memset(raw_luidB, 0xBB, sizeof(raw_luidB));
    memset(raw_luidC, 0xDD, sizeof(raw_luidC));

    uint64_t cookie_val = 0x2980AABBCCDDEEFFULL;
    memcpy(raw_cookie + 1u, &cookie_val, sizeof(cookie_val));

    SetLastError(0x29801111u);
    CHECK(pNtUserCreateActivationObject(
        winA, (const uint64_t *)(raw_cookie + 1u), (ActLuid *)(raw_luidA + 1u)));
    CHECK(GetLastError() == 0x29801111u);

    SetLastError(0x29802222u);
    CHECK(pOrd2633CreateAO(
        winB, (const uint64_t *)(raw_cookie + 1u), (ActLuid *)(raw_luidB + 3u)));
    CHECK(GetLastError() == 0x29802222u);

    CHECK(pNtUserCreateActivationObject(
        winC, (const uint64_t *)(raw_cookie + 1u), (ActLuid *)(raw_luidC + 5u)));

    ActLuid luidA, luidB, luidC;
    memcpy(&luidA, raw_luidA + 1u, sizeof(ActLuid));
    memcpy(&luidB, raw_luidB + 3u, sizeof(ActLuid));
    memcpy(&luidC, raw_luidC + 5u, sizeof(ActLuid));
    CHECK(luid_nonzero(&luidA) && luid_nonzero(&luidB) && luid_nonzero(&luidC));
    CHECK(!luid_eq(&luidA, &luidB) && !luid_eq(&luidB, &luidC) && !luid_eq(&luidA, &luidC));

    // Parameter & access gates before any AO is foreground.
    ActLuid unknown = { 0xDEADBEEFu, 0x298 };
    SetLastError(0);
    CHECK(!pNtUserConfigureActivationObject(&unknown, ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT, 4u, 4u));
    CHECK(GetLastError() == ERROR_NOT_FOUND);

    SetLastError(0);
    CHECK(!pNtUserConfigureActivationObject(&unknown, ACT_REASON_SYSTEM, ACT_BEHAVIOR_QUIET, 4u, 4u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(!pNtUserConfigureActivationObject(&luidA, ACT_REASON_INPUT, ACT_BEHAVIOR_DEFAULT, 4u, 4u));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    SetLastError(0);
    CHECK(!pNtUserConfigureActivationObject(&luidA, 2u, 0u, 4u, 4u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(!pNtUserConfigureActivationObject(&luidA, ACT_REASON_SYSTEM, 2u, 4u, 4u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // behavior == 1 requires CheckProcessForeground -> ERROR_ACCESS_DENIED while no AO foreground.
    SetLastError(0);
    CHECK(!pNtUserConfigureActivationObject(&luidA, ACT_REASON_SYSTEM, ACT_BEHAVIOR_QUIET, 4u, 4u));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    // Destroy absent LUID succeeds preserving LastError.
    SetLastError(0x29803333u);
    CHECK(pNtUserDestroyActivationObject(&unknown));
    CHECK(GetLastError() == 0x29803333u);

    // Redirection error distinction: absent src -> ERROR_NOT_FOUND, absent non-zero dst -> ERROR_INVALID_PARAMETER.
    SetLastError(0);
    CHECK(!pNtUserSetForegroundRedirectionForActivationObject(&unknown, &luidB));
    CHECK(GetLastError() == ERROR_NOT_FOUND);

    SetLastError(0);
    CHECK(!pNtUserSetForegroundRedirectionForActivationObject(&luidA, &unknown));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Activate luidA via unaligned pointer -> clears ClipCursor, activates winA.
    RECT small_clip = { 16, 16, 64, 64 };
    RECT got_clip = { 0, 0, 0, 0 };
    CHECK(pClipCursor(&small_clip));
    CHECK(pGetClipCursor(&got_clip) && rect_eq(&got_clip, &small_clip));

    g_last_activated = NULL;
    SetLastError(0x29804444u);
    CHECK(pNtUserConfigureActivationObject(
        (const ActLuid *)(raw_luidA + 1u), ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
        ACT_STATE_FOREGROUND, ACT_STATE_FOREGROUND));
    CHECK(GetLastError() == 0x29804444u);
    CHECK(pGetForegroundWindow() == winA);
    CHECK(pGetActiveWindow() == winA);
    CHECK(g_last_activated == winA);
    CHECK(pGetClipCursor(&got_clip) && !rect_eq(&got_clip, &small_clip));

    // Re-configuring already-foreground luidA is idempotent (preserves ClipCursor).
    CHECK(pClipCursor(&small_clip));
    CHECK(pOrd2647ConfigureAO(
        (const ActLuid *)(raw_luidA + 1u), ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
        ACT_STATE_FOREGROUND, ACT_STATE_FOREGROUND));
    CHECK(pGetClipCursor(&got_clip) && rect_eq(&got_clip, &small_clip));

    // Disable activatable bit on luidB -> foreground request fails ERROR_INVALID_STATE.
    CHECK(pOrd2647ConfigureAO(
        (const ActLuid *)(raw_luidB + 3u), ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
        ACT_STATE_ACTIVATABLE, 0u));
    SetLastError(0);
    CHECK(!pOrd2647ConfigureAO(
        (const ActLuid *)(raw_luidB + 3u), ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
        ACT_STATE_FOREGROUND, ACT_STATE_FOREGROUND));
    CHECK(GetLastError() == ERROR_INVALID_STATE);
    CHECK(pGetForegroundWindow() == winA);

    // Atomic enable activatable + foreground (mask=5, val=5) switches winA -> winB.
    g_last_deactivated = NULL;
    g_last_activated = NULL;
    CHECK(pNtUserConfigureActivationObject(
        (const ActLuid *)(raw_luidB + 3u), ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
        ACT_STATE_ACTIVATABLE | ACT_STATE_FOREGROUND,
        ACT_STATE_ACTIVATABLE | ACT_STATE_FOREGROUND));
    CHECK(pGetForegroundWindow() == winB);
    CHECK(g_last_deactivated == winA);
    CHECK(g_last_activated == winB);
    CHECK(pGetClipCursor(&got_clip) && !rect_eq(&got_clip, &small_clip));

    // Quiet handoff (behavior == 1) now permitted because current process owns AO foreground:
    // clears ClipCursor and updates AO foreground without posting WM_ACTIVATE.
    CHECK(pClipCursor(&small_clip));
    LONG before_act = g_activate_events;
    CHECK(pNtUserConfigureActivationObject(
        &luidA, ACT_REASON_SYSTEM, ACT_BEHAVIOR_QUIET,
        ACT_STATE_FOREGROUND, ACT_STATE_FOREGROUND));
    CHECK(g_activate_events == before_act);
    CHECK(pGetClipCursor(&got_clip) && !rect_eq(&got_clip, &small_clip));

    // Deferred redirection (luidC -> luidB) then configuring luidC activates winB.
    CHECK(pNtUserSetForegroundRedirectionForActivationObject(
        (const ActLuid *)(raw_luidC + 5u), (const ActLuid *)(raw_luidB + 3u)));
    CHECK(pNtUserConfigureActivationObject(
        (const ActLuid *)(raw_luidC + 5u), ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
        ACT_STATE_FOREGROUND, ACT_STATE_FOREGROUND));
    CHECK(pGetForegroundWindow() == winB);

    // Configuring luidC again while redirect target luidB is already foreground -> ERROR_INVALID_STATE.
    SetLastError(0);
    CHECK(!pNtUserConfigureActivationObject(
        &luidC, ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
        ACT_STATE_FOREGROUND, ACT_STATE_FOREGROUND));
    CHECK(GetLastError() == ERROR_INVALID_STATE);

    // Live immediate redirection handoff: luidB (foreground) -> luidA (activatable).
    CHECK(pClipCursor(&small_clip));
    g_last_activated = NULL;
    CHECK(pNtUserSetForegroundRedirectionForActivationObject(&luidB, &luidA));
    CHECK(pGetForegroundWindow() == winA);
    CHECK(g_last_activated == winA);
    CHECK(pGetClipCursor(&got_clip) && !rect_eq(&got_clip, &small_clip));

    // Clear redirection with zero LUID, then verify stale-target self-healing.
    ActLuid zero_luid = { 0u, 0 };
    CHECK(pNtUserSetForegroundRedirectionForActivationObject(&luidB, &zero_luid));
    CHECK(pNtUserSetForegroundRedirectionForActivationObject(&luidB, &luidC));
    CHECK(pOrd2648DestroyAO((const ActLuid *)(raw_luidC + 5u)));
    CHECK(pNtUserConfigureActivationObject(
        &luidB, ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
        ACT_STATE_FOREGROUND, ACT_STATE_FOREGROUND));
    CHECK(pGetForegroundWindow() == winB);

    // Zap foreground via Configure(mask=4, val=0) clears ClipCursor and deactivates winB.
    CHECK(pClipCursor(&small_clip));
    g_last_deactivated = NULL;
    CHECK(pNtUserConfigureActivationObject(
        &luidB, ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT, ACT_STATE_FOREGROUND, 0u));
    CHECK(pGetForegroundWindow() == NULL);
    CHECK(g_last_deactivated == winB);
    CHECK(pGetClipCursor(&got_clip) && !rect_eq(&got_clip, &small_clip));

    // Destroy foreground AO zaps foreground and clears ClipCursor.
    CHECK(pNtUserConfigureActivationObject(
        &luidA, ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
        ACT_STATE_FOREGROUND, ACT_STATE_FOREGROUND));
    CHECK(pGetForegroundWindow() == winA);
    CHECK(pClipCursor(&small_clip));
    CHECK(pOrd2648DestroyAO((const ActLuid *)(raw_luidA + 1u)));
    CHECK(pGetForegroundWindow() == NULL);
    CHECK(pGetClipCursor(&got_clip) && !rect_eq(&got_clip, &small_clip));

    SetLastError(0);
    CHECK(!pNtUserConfigureActivationObject(&luidA, 0u, 0u, 4u, 4u));
    CHECK(GetLastError() == ERROR_NOT_FOUND);

    CHECK(pNtUserDestroyActivationObject(&luidB));
    CHECK(pDestroyWindow(winC));
    CHECK(pDestroyWindow(winB));
    CHECK(pDestroyWindow(winA));

    // =========================================================================
    // 3. Cross-thread ownership & thread-exit teardown (OnThreadTermination).
    // =========================================================================
    {
        WorkerCtx wctx;
        memset(&wctx, 0, sizeof(wctx));
        wctx.pCreateWindowExW = pCreateWindowExW;
        wctx.pDestroyWindow = pDestroyWindow;
        wctx.pCreateAO = pNtUserCreateActivationObject;
        wctx.pConfigureAO = pNtUserConfigureActivationObject;
        wctx.class_name = wc.lpszClassName;
        wctx.hinst = wc.hInstance;
        wctx.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
        wctx.ev_exit = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(wctx.ev_ready != NULL && wctx.ev_exit != NULL);

        HANDLE thr = CreateThread(NULL, 0, worker_thread_proc, &wctx, 0, NULL);
        CHECK(thr != NULL);
        CHECK(wait_with_sent(wctx.ev_ready));
        CHECK(wctx.ok == 1);

        // Main thread cannot create AO on worker's HWND or destroy worker's AO.
        ActLuid bad_out = { 0u, 0 };
        SetLastError(0);
        CHECK(!pNtUserCreateActivationObject(wctx.worker_hwnd, &cookie_val, &bad_out));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(!pNtUserDestroyActivationObject(&wctx.worker_luid));
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);

        // Set ClipCursor, let worker exit -> detach_queue retires worker_luid & clears ClipCursor.
        CHECK(pClipCursor(&small_clip));
        SetEvent(wctx.ev_exit);
        CHECK(wait_with_sent(thr));
        CloseHandle(thr);
        CloseHandle(wctx.ev_ready);
        CloseHandle(wctx.ev_exit);

        CHECK(pGetClipCursor(&got_clip) && !rect_eq(&got_clip, &small_clip));
        SetLastError(0);
        CHECK(!pNtUserConfigureActivationObject(&wctx.worker_luid, 0u, 0u, 4u, 4u));
        CHECK(GetLastError() == ERROR_NOT_FOUND);
    }

    // =========================================================================
    // 4. Callback revalidation & reentrancy safety.
    // =========================================================================
    {
        HWND wOld = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
            40, 40, 120, 100, NULL, NULL, wc.hInstance, NULL);
        HWND wDoomed = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
            60, 60, 120, 100, NULL, NULL, wc.hInstance, NULL);
        HWND wReent = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
            80, 80, 120, 100, NULL, NULL, wc.hInstance, NULL);
        HWND wDead = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
            100, 100, 120, 100, NULL, NULL, wc.hInstance, NULL);
        CHECK(wOld != NULL && wDoomed != NULL && wReent != NULL && wDead != NULL);

        ActLuid lOld, lDoomed, lReent, lDead;
        CHECK(pNtUserCreateActivationObject(wOld, &cookie_val, &lOld));
        CHECK(pNtUserCreateActivationObject(wDoomed, &cookie_val, &lDoomed));
        CHECK(pNtUserCreateActivationObject(wReent, &cookie_val, &lReent));
        CHECK(pNtUserCreateActivationObject(wDead, &cookie_val, &lDead));

        CHECK(pNtUserConfigureActivationObject(&lOld, 0u, 0u, 4u, 4u));
        CHECK(pGetForegroundWindow() == wOld);

        // Destroyed HWND rejected on behavior == 1 revalidation.
        CHECK(pDestroyWindow(wDead));
        SetLastError(0);
        CHECK(!pNtUserConfigureActivationObject(&lDead, ACT_REASON_SYSTEM, ACT_BEHAVIOR_QUIET, 4u, 4u));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(pNtUserDestroyActivationObject(&lDead));

        // Mode 1: WM_ACTIVATE(WA_INACTIVE) destroys wDoomed & lDoomed mid-transition.
        g_doomed_hwnd = wDoomed;
        g_doomed_luid = lDoomed;
        InterlockedExchange(&g_mode_on_inactivate, 1);
        CHECK(pNtUserConfigureActivationObject(&lDoomed, 0u, 0u, 4u, 4u));
        CHECK(pGetForegroundWindow() != wDoomed);
        CHECK(pGetFocus() != wDoomed);

        // Mode 2: Reentrant Configure to lReent from inside wOld's WM_ACTIVATE(WA_INACTIVE).
        HWND wMid = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
            70, 70, 120, 100, NULL, NULL, wc.hInstance, NULL);
        CHECK(wMid != NULL);
        ActLuid lMid;
        CHECK(pNtUserCreateActivationObject(wMid, &cookie_val, &lMid));
        CHECK(pNtUserConfigureActivationObject(&lOld, 0u, 0u, 4u, 4u));
        CHECK(pGetForegroundWindow() == wOld);

        g_reentrant_luid = lReent;
        InterlockedExchange(&g_mode_on_inactivate, 2);
        CHECK(pNtUserConfigureActivationObject(&lMid, 0u, 0u, 4u, 4u));
        CHECK(pGetForegroundWindow() == wReent);

        CHECK(pNtUserDestroyActivationObject(&lMid));
        CHECK(pNtUserDestroyActivationObject(&lReent));
        CHECK(pNtUserDestroyActivationObject(&lOld));
        CHECK(pDestroyWindow(wMid));
        CHECK(pDestroyWindow(wReent));
        CHECK(pDestroyWindow(wOld));
    }

    CHECK(pClipCursor(NULL));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(w32u));

    puts("PASS zero_act298");
    return 0;
}
