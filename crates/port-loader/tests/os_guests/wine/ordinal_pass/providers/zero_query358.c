// Verified Win64 dynamic guest test for Windows 10 activation-object query syscall
// (win32u/act298.rs):
//   - win32u!NtUserQueryActivationObject
//
// Retail Win64 evidence:
// - Windows 10 10.0.19041.1526 win32kbase.sys + win32kbase.pdb (79576A998A0C9DD76C4807FAFC6F05B71):
//   - NtUserQueryActivationObject (RVA 0xaf840): (const LUID *, ActivationObjectInformation *) -> BOOL.
//     Reads unaligned 8-byte LUID first (SEH -> FALSE + ERROR_INVALID_PARAMETER 87); calls
//     CActivationObjectManager::QueryActivationObject (RVA 0x8234c, no ownership check; absent ->
//     STATUS_NOT_FOUND -> ERROR_NOT_FOUND 1168 before probing output); writes unaligned 16-byte
//     ActivationObjectInformation (+0 uint64_t cookie, +8 uint32_t state, +12 uint32_t group_id = 1,
//     default group created at 0x977ad and bound on create at 0x81c2d; SEH on write -> FALSE +
//     ERROR_INVALID_PARAMETER 87); returns TRUE preserving LastError.
//   - NtUserCreateActivationGroup / NtUserDestroyActivationGroup are ICF-folded constant FALSE
//     at RVA 0x1321e0 and remain withheld blocked stubs.
// - Wine 12 user32.spec does not declare ordinal #2646 (skips #2645 -> #2647), so only
//   win32u!NtUserQueryActivationObject is tested here.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif
#ifndef PAGE_GUARD
#define PAGE_GUARD 0x100u
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif
#ifndef PM_NOREMOVE
#define PM_NOREMOVE 0x0000u
#endif

#define ACT_STATE_ACTIVATABLE          0x1u
#define ACT_STATE_NO_SYSTEM_ACTIVATION 0x2u
#define ACT_STATE_FOREGROUND           0x4u
#define ACT_DEFAULT_GROUP_ID           1u

#define ACT_REASON_SYSTEM    0u
#define ACT_BEHAVIOR_DEFAULT 0u
#define ACT_BEHAVIOR_QUIET   1u
#define PAGE_STRIDE          0x4000u

typedef struct {
    DWORD LowPart;
    LONG HighPart;
} ActLuid;
_Static_assert(sizeof(ActLuid) == 8, "Win64 LUID size");

typedef struct {
    uint64_t Cookie;
    UINT32 State;
    UINT32 GroupId;
} ActObjectInfo;
_Static_assert(sizeof(ActObjectInfo) == 16, "Win64 ActivationObjectInformation size");
_Static_assert(offsetof(ActObjectInfo, Cookie) == 0, "Cookie offset");
_Static_assert(offsetof(ActObjectInfo, State) == 8, "State offset");
_Static_assert(offsetof(ActObjectInfo, GroupId) == 12, "GroupId offset");

typedef BOOL    (WINAPI *PFN_CreateAO)(HWND, const uint64_t *, ActLuid *);
typedef BOOL    (WINAPI *PFN_ConfigureAO)(const ActLuid *, UINT32, UINT32, UINT32, UINT32);
typedef BOOL    (WINAPI *PFN_DestroyAO)(const ActLuid *);
typedef BOOL    (WINAPI *PFN_SetFgRedirAO)(const ActLuid *, const ActLuid *);
typedef BOOL    (WINAPI *PFN_QueryAO)(const ActLuid *, ActObjectInfo *);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *PFN_GetForegroundWindow)(void);
typedef BOOL    (WINAPI *PFN_ClipCursor)(const RECT *);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);

static PFN_DefWindowProcW g_def_wndproc = NULL;
static PFN_PeekMessageW g_peek_message = NULL;

static LRESULT CALLBACK query358_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static BOOL wait_with_sent(HANDLE event) {
    DWORD start = GetTickCount();
    do {
        DWORD w = WaitForSingleObject(event, 5);
        if (w != WAIT_TIMEOUT) return w == WAIT_OBJECT_0;
        MSG msg;
        g_peek_message(&msg, NULL, 0, 0, PM_NOREMOVE);
    } while (GetTickCount() - start < 5000u);
    return FALSE;
}

static int info_eq(const ActObjectInfo *a, const ActObjectInfo *b) {
    return a->Cookie == b->Cookie && a->State == b->State && a->GroupId == b->GroupId;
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
    uint64_t worker_cookie;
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
    if (!ctx->pCreateAO(ctx->worker_hwnd, &ctx->worker_cookie, &ctx->worker_luid) ||
        (ctx->worker_luid.LowPart == 0u && ctx->worker_luid.HighPart == 0)) {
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
    // Exit without calling NtUserDestroyActivationObject so thread/window teardown retires it.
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
    BIND(w32u, NtUserQueryActivationObject, PFN_QueryAO);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, GetForegroundWindow, PFN_GetForegroundWindow);
    BIND(u32, ClipCursor, PFN_ClipCursor);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);

    g_def_wndproc = pDefWindowProcW;
    g_peek_message = pPeekMessageW;

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = query358_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroQuery358Class";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND winA = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
        40, 40, 160, 120, NULL, NULL, wc.hInstance, NULL);
    HWND winB = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
        60, 60, 160, 120, NULL, NULL, wc.hInstance, NULL);
    CHECK(winA != NULL && winB != NULL);

    uint64_t cookieA = 0x1122334455667788ULL;
    uint64_t cookieB = 0x99AABBCCDDEEFF01ULL;
    ActLuid luidA = { 0u, 0 };
    ActLuid luidB = { 0u, 0 };
    CHECK(pNtUserCreateActivationObject(winA, &cookieA, &luidA));
    CHECK(pNtUserCreateActivationObject(winB, &cookieB, &luidB));
    CHECK(luidA.LowPart != 0u || luidA.HighPart != 0);
    CHECK(luidB.LowPart != 0u || luidB.HighPart != 0);

    // =========================================================================
    // 1. Guard/page checks, checked pointer failures, and error precedence.
    // =========================================================================
    {
        unsigned char *pages = (unsigned char *)VirtualAlloc(
            NULL, 2u * PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pages != NULL);
        memset(pages, 0xCC, PAGE_STRIDE);

        unsigned char *ro_page = (unsigned char *)VirtualAlloc(
            NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro_page != NULL);
        memcpy(ro_page + 1u, &luidA, sizeof(ActLuid));
        DWORD old_prot = 0;
        CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

        ActObjectInfo sentinel = { 0xDEADBEEFCAFEBABEULL, 0xA5A55A5Au, 0x5A5AA5A5u };
        ActObjectInfo info = sentinel;

        // Bad p_luid reads -> FALSE + ERROR_INVALID_PARAMETER (87), even if out_info is NULL.
        const ActLuid *bad_luids[] = {
            NULL,
            (const ActLuid *)(uintptr_t)0x1000u,
            (const ActLuid *)(pages + PAGE_STRIDE),
            (const ActLuid *)(pages + PAGE_STRIDE - 4u),
            (const ActLuid *)(pages + PAGE_STRIDE - 7u),
        };
        for (size_t i = 0; i < sizeof(bad_luids) / sizeof(bad_luids[0]); ++i) {
            SetLastError(0);
            CHECK(!pNtUserQueryActivationObject(bad_luids[i], &info));
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
            CHECK(info_eq(&info, &sentinel));

            SetLastError(0);
            CHECK(!pNtUserQueryActivationObject(bad_luids[i], NULL));
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        }

        // Absent LUID (and zero LUID) -> FALSE + ERROR_NOT_FOUND (1168) BEFORE probing out_info.
        ActLuid absent = { 0xDEAD0358u, 0x19041 };
        ActLuid zero_luid = { 0u, 0 };
        const ActLuid *missing_luids[] = { &absent, &zero_luid };
        ActObjectInfo *out_probes[] = {
            &info,
            NULL,
            (ActObjectInfo *)(uintptr_t)0x1000u,
            (ActObjectInfo *)ro_page,
            (ActObjectInfo *)(pages + PAGE_STRIDE),
            (ActObjectInfo *)(pages + PAGE_STRIDE - 8u),
        };
        for (size_t m = 0; m < 2u; ++m) {
            for (size_t i = 0; i < sizeof(out_probes) / sizeof(out_probes[0]); ++i) {
                SetLastError(0);
                CHECK(!pNtUserQueryActivationObject(missing_luids[m], out_probes[i]));
                CHECK(GetLastError() == ERROR_NOT_FOUND);
            }
        }
        CHECK(info_eq(&info, &sentinel));

        // Bad out_info writes on a live LUID -> FALSE + ERROR_INVALID_PARAMETER (87).
        ActObjectInfo *bad_outs[] = {
            NULL,
            (ActObjectInfo *)(uintptr_t)0x1000u,
            (ActObjectInfo *)ro_page,
            (ActObjectInfo *)(ro_page + 1u),
            (ActObjectInfo *)(pages + PAGE_STRIDE),
            (ActObjectInfo *)(pages + PAGE_STRIDE - 15u),
            (ActObjectInfo *)(pages + PAGE_STRIDE - 8u),
            (ActObjectInfo *)(pages + PAGE_STRIDE - 1u),
        };
        for (size_t i = 0; i < sizeof(bad_outs) / sizeof(bad_outs[0]); ++i) {
            SetLastError(0);
            CHECK(!pNtUserQueryActivationObject(&luidA, bad_outs[i]));
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        }
        // RW tail before PAGE_NOACCESS must remain untouched.
        for (size_t i = 0; i < 16u; ++i) {
            CHECK(pages[PAGE_STRIDE - 16u + i] == 0xCCu);
        }

        // Second page = PAGE_GUARD: straddling & direct reads/writes fail with 87; absent still 1168.
        CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot));
        SetLastError(0);
        CHECK(!pNtUserQueryActivationObject((const ActLuid *)(pages + PAGE_STRIDE - 4u), &info));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot));
        SetLastError(0);
        CHECK(!pNtUserQueryActivationObject((const ActLuid *)(pages + PAGE_STRIDE), &info));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot));
        SetLastError(0);
        CHECK(!pNtUserQueryActivationObject(&luidA, (ActObjectInfo *)(pages + PAGE_STRIDE - 12u)));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot));
        SetLastError(0);
        CHECK(!pNtUserQueryActivationObject(&luidA, (ActObjectInfo *)(pages + PAGE_STRIDE)));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        CHECK(VirtualProtect(pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot));
        SetLastError(0);
        CHECK(!pNtUserQueryActivationObject(&absent, (ActObjectInfo *)(pages + PAGE_STRIDE)));
        CHECK(GetLastError() == ERROR_NOT_FOUND);

        // Exact-fit right before PAGE_GUARD succeeds preserving LastError.
        memcpy(pages + PAGE_STRIDE - 24u, &luidA, sizeof(ActLuid));
        SetLastError(0x35800001u);
        CHECK(pNtUserQueryActivationObject(
            (const ActLuid *)(pages + PAGE_STRIDE - 24u),
            (ActObjectInfo *)(pages + PAGE_STRIDE - 16u)));
        CHECK(GetLastError() == 0x35800001u);
        ActObjectInfo tail_got;
        memcpy(&tail_got, pages + PAGE_STRIDE - 16u, sizeof(ActObjectInfo));
        CHECK(tail_got.Cookie == cookieA);
        CHECK(tail_got.State == ACT_STATE_ACTIVATABLE);
        CHECK(tail_got.GroupId == ACT_DEFAULT_GROUP_ID);

        // Readable unaligned LUID on PAGE_READONLY succeeds preserving LastError.
        ActObjectInfo ro_got;
        memset(&ro_got, 0, sizeof(ro_got));
        SetLastError(0x35800002u);
        CHECK(pNtUserQueryActivationObject((const ActLuid *)(ro_page + 1u), &ro_got));
        CHECK(GetLastError() == 0x35800002u);
        CHECK(ro_got.Cookie == cookieA);
        CHECK(ro_got.State == ACT_STATE_ACTIVATABLE);
        CHECK(ro_got.GroupId == ACT_DEFAULT_GROUP_ID);

        CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
        CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    }

    // =========================================================================
    // 2. Unaligned buffers (with guard sentinels), aliasing, and LastError.
    // =========================================================================
    {
        unsigned char raw_luid[16];
        unsigned char raw_out[32];
        memset(raw_luid, 0xAA, sizeof(raw_luid));
        memset(raw_out, 0x5A, sizeof(raw_out));
        memcpy(raw_luid + 3u, &luidA, sizeof(ActLuid));

        SetLastError(0x35800003u);
        CHECK(pNtUserQueryActivationObject(
            (const ActLuid *)(raw_luid + 3u),
            (ActObjectInfo *)(raw_out + 5u)));
        CHECK(GetLastError() == 0x35800003u);

        for (size_t i = 0; i < 5u; ++i) CHECK(raw_out[i] == 0x5Au);
        for (size_t i = 21u; i < sizeof(raw_out); ++i) CHECK(raw_out[i] == 0x5Au);

        uint64_t got_cookie = 0;
        UINT32 got_state = 0;
        UINT32 got_group = 0;
        memcpy(&got_cookie, raw_out + 5u + 0u, sizeof(got_cookie));
        memcpy(&got_state, raw_out + 5u + 8u, sizeof(got_state));
        memcpy(&got_group, raw_out + 5u + 12u, sizeof(got_group));
        CHECK(got_cookie == cookieA);
        CHECK(got_state == ACT_STATE_ACTIVATABLE);
        CHECK(got_group == ACT_DEFAULT_GROUP_ID);

        // In-place aliasing (p_luid == out_info, unaligned +1).
        unsigned char alias[24];
        memset(alias, 0xEE, sizeof(alias));
        memcpy(alias + 1u, &luidB, sizeof(ActLuid));
        CHECK(pNtUserQueryActivationObject(
            (const ActLuid *)(alias + 1u),
            (ActObjectInfo *)(alias + 1u)));
        ActObjectInfo alias_got;
        memcpy(&alias_got, alias + 1u, sizeof(ActObjectInfo));
        CHECK(alias_got.Cookie == cookieB);
        CHECK(alias_got.State == ACT_STATE_ACTIVATABLE);
        CHECK(alias_got.GroupId == ACT_DEFAULT_GROUP_ID);
    }

    // =========================================================================
    // 3. Live state mutations and foreground transitions.
    // =========================================================================
    {
        ActObjectInfo infoA, infoB;

        // Clear ACTIVATABLE -> state 0x0.
        CHECK(pNtUserConfigureActivationObject(
            &luidA, ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT, ACT_STATE_ACTIVATABLE, 0u));
        CHECK(pNtUserQueryActivationObject(&luidA, &infoA));
        CHECK(infoA.Cookie == cookieA);
        CHECK(infoA.State == 0u);
        CHECK(infoA.GroupId == ACT_DEFAULT_GROUP_ID);

        // Set NO_SYSTEM_ACTIVATION -> state 0x2.
        CHECK(pNtUserConfigureActivationObject(
            &luidA, ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
            ACT_STATE_NO_SYSTEM_ACTIVATION, ACT_STATE_NO_SYSTEM_ACTIVATION));
        CHECK(pNtUserQueryActivationObject(&luidA, &infoA));
        CHECK(infoA.State == ACT_STATE_NO_SYSTEM_ACTIVATION);

        // Atomic ACTIVATABLE | FOREGROUND -> state 0x7 (1 | 2 | 4).
        CHECK(pNtUserConfigureActivationObject(
            &luidA, ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
            ACT_STATE_ACTIVATABLE | ACT_STATE_FOREGROUND,
            ACT_STATE_ACTIVATABLE | ACT_STATE_FOREGROUND));
        CHECK(pGetForegroundWindow() == winA);
        CHECK(pNtUserQueryActivationObject(&luidA, &infoA));
        CHECK(infoA.State == (ACT_STATE_ACTIVATABLE | ACT_STATE_NO_SYSTEM_ACTIVATION | ACT_STATE_FOREGROUND));
        CHECK(infoA.GroupId == ACT_DEFAULT_GROUP_ID);

        // Normal foreground switch A -> B.
        CHECK(pNtUserConfigureActivationObject(
            &luidB, ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT,
            ACT_STATE_FOREGROUND, ACT_STATE_FOREGROUND));
        CHECK(pGetForegroundWindow() == winB);
        CHECK(pNtUserQueryActivationObject(&luidA, &infoA));
        CHECK(pNtUserQueryActivationObject(&luidB, &infoB));
        CHECK(infoA.State == (ACT_STATE_ACTIVATABLE | ACT_STATE_NO_SYSTEM_ACTIVATION));
        CHECK(infoB.State == (ACT_STATE_ACTIVATABLE | ACT_STATE_FOREGROUND));
        CHECK(infoA.GroupId == ACT_DEFAULT_GROUP_ID);
        CHECK(infoB.GroupId == ACT_DEFAULT_GROUP_ID);

        // Quiet foreground handoff B -> A (behavior == 1).
        CHECK(pNtUserConfigureActivationObject(
            &luidA, ACT_REASON_SYSTEM, ACT_BEHAVIOR_QUIET,
            ACT_STATE_FOREGROUND, ACT_STATE_FOREGROUND));
        CHECK(pNtUserQueryActivationObject(&luidA, &infoA));
        CHECK(pNtUserQueryActivationObject(&luidB, &infoB));
        CHECK(infoA.State == (ACT_STATE_ACTIVATABLE | ACT_STATE_NO_SYSTEM_ACTIVATION | ACT_STATE_FOREGROUND));
        CHECK(infoB.State == ACT_STATE_ACTIVATABLE);

        // Live foreground redirection handoff A -> B.
        CHECK(pNtUserSetForegroundRedirectionForActivationObject(&luidA, &luidB));
        CHECK(pGetForegroundWindow() == winB);
        CHECK(pNtUserQueryActivationObject(&luidA, &infoA));
        CHECK(pNtUserQueryActivationObject(&luidB, &infoB));
        CHECK(infoA.State == (ACT_STATE_ACTIVATABLE | ACT_STATE_NO_SYSTEM_ACTIVATION));
        CHECK(infoB.State == (ACT_STATE_ACTIVATABLE | ACT_STATE_FOREGROUND));

        // Zap foreground on B -> clears FOREGROUND bit.
        CHECK(pNtUserConfigureActivationObject(
            &luidB, ACT_REASON_SYSTEM, ACT_BEHAVIOR_DEFAULT, ACT_STATE_FOREGROUND, 0u));
        CHECK(pGetForegroundWindow() == NULL);
        CHECK(pNtUserQueryActivationObject(&luidB, &infoB));
        CHECK(infoB.State == ACT_STATE_ACTIVATABLE);
    }

    // =========================================================================
    // 4. Cross-thread query (no ownership requirement) & thread-exit retirement.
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
        wctx.worker_cookie = 0xCAFEBABE35800042ULL;
        wctx.ev_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
        wctx.ev_exit = CreateEventW(NULL, TRUE, FALSE, NULL);
        CHECK(wctx.ev_ready != NULL && wctx.ev_exit != NULL);

        HANDLE thr = CreateThread(NULL, 0, worker_thread_proc, &wctx, 0, NULL);
        CHECK(thr != NULL);
        CHECK(wait_with_sent(wctx.ev_ready));
        CHECK(wctx.ok == 1);

        // Main thread can query worker's AO with no ownership requirement.
        ActObjectInfo winfo;
        memset(&winfo, 0, sizeof(winfo));
        SetLastError(0x35800004u);
        CHECK(pNtUserQueryActivationObject(&wctx.worker_luid, &winfo));
        CHECK(GetLastError() == 0x35800004u);
        CHECK(winfo.Cookie == wctx.worker_cookie);
        CHECK(winfo.State == (ACT_STATE_ACTIVATABLE | ACT_STATE_FOREGROUND));
        CHECK(winfo.GroupId == ACT_DEFAULT_GROUP_ID);

        SetEvent(wctx.ev_exit);
        CHECK(wait_with_sent(thr));
        CloseHandle(thr);
        CloseHandle(wctx.ev_ready);
        CloseHandle(wctx.ev_exit);

        // After worker teardown, querying worker_luid returns ERROR_NOT_FOUND (1168).
        SetLastError(0);
        CHECK(!pNtUserQueryActivationObject(&wctx.worker_luid, &winfo));
        CHECK(GetLastError() == ERROR_NOT_FOUND);
    }

    // =========================================================================
    // 5. Destroyed AO and DestroyWindow retirement -> ERROR_NOT_FOUND (1168).
    // =========================================================================
    {
        CHECK(pNtUserDestroyActivationObject(&luidA));
        SetLastError(0);
        CHECK(!pNtUserQueryActivationObject(&luidA, NULL));
        CHECK(GetLastError() == ERROR_NOT_FOUND);

        ActObjectInfo infoB;
        CHECK(pDestroyWindow(winB));
        SetLastError(0);
        CHECK(!pNtUserQueryActivationObject(&luidB, &infoB));
        CHECK(GetLastError() == ERROR_NOT_FOUND);
    }

    CHECK(pDestroyWindow(winA));
    CHECK(pClipCursor(NULL));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(w32u));

    puts("PASS zero_query358");
    return 0;
}
