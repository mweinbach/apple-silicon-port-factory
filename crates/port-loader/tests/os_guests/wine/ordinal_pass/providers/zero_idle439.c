// Dynamic Win64 guest test for WS03 x64 verified guest-local msctf.dll export:
//   TF_CheckThreadInputIdle (msctf.dll/45D6CC809f000, PDB 9D1D20A415244E3CB8544D17525F91EA2,
//   ord #18, RVA 0x320d0..0x32433)
// Verifies same-thread fast path preserving LastError, zero/unknown/unactivated
// TID WAIT_FAILED rejection, genuine per-thread CicMarshalWndClass HWND creation
// tied strictly to activated ITfThreadMgr/ITfThreadMgrEx with exact WS03 title
// and WS_POPUP|WS_DISABLED style under HWND_MESSAGE, genuine unpumped and
// subclass-swallowed WAIT_TIMEOUT (zero polling / synthetic completion), real
// message-pump MSUIM.Msg.CheckThreadInputIdel delivery + named event
// MSCTF.CheckThreadInptIdle.Event.<tid>.<token> verification, reentrant
// same-thread call inside WndProc, concurrent cross-thread waiters, nested
// Activate/Deactivate lifetime, WM_CLOSE teardown, active Release teardown, and
// post-thread-exit cleanup.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#ifndef GCW_ATOM
#define GCW_ATOM (-32)
#endif
#ifndef GWL_STYLE
#define GWL_STYLE (-16)
#endif
#ifndef GWLP_WNDPROC
#define GWLP_WNDPROC (-4)
#endif

#define TEST_HWND_MESSAGE       ((HWND)(INT_PTR)-3)
#define TEST_EVENT_ALL_ACCESS   0x001F0003u

#define WM_WORKER_QUIT           (WM_APP + 1u)
#define WM_WORKER_DEACTIVATE     (WM_APP + 2u)
#define WM_WORKER_ACTIVATE       (WM_APP + 3u)
#define WM_WORKER_RELEASE_ACTIVE (WM_APP + 4u)

typedef DWORD    (WINAPI *fn_TF_CheckThreadInputIdle)(DWORD, DWORD);
typedef HRESULT  (WINAPI *fn_TF_CreateThreadMgr)(void **);
typedef HWND     (WINAPI *fn_FindWindowExA)(HWND, HWND, LPCSTR, LPCSTR);
typedef BOOL     (WINAPI *fn_IsWindow)(HWND);
typedef DWORD    (WINAPI *fn_GetWindowThreadProcessId)(HWND, LPDWORD);
typedef ULONG_PTR (WINAPI *fn_GetClassLongPtrA)(HWND, int);
typedef int      (WINAPI *fn_GetClassNameA)(HWND, LPSTR, int);
typedef LONG_PTR (WINAPI *fn_GetWindowLongPtrA)(HWND, int);
typedef LONG_PTR (WINAPI *fn_SetWindowLongPtrA)(HWND, int, LONG_PTR);
typedef LRESULT  (WINAPI *fn_CallWindowProcA)(WNDPROC, HWND, UINT, WPARAM, LPARAM);
typedef LRESULT  (WINAPI *fn_DefWindowProcA)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT  (WINAPI *fn_SendMessageA)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL     (WINAPI *fn_PostThreadMessageW)(DWORD, UINT, WPARAM, LPARAM);
typedef BOOL     (WINAPI *fn_GetMessageW)(LPMSG, HWND, UINT, UINT);
typedef LRESULT  (WINAPI *fn_DispatchMessageW)(const MSG *);
typedef UINT     (WINAPI *fn_RegisterWindowMessageA)(LPCSTR);

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *Activate)(void *, DWORD *);
    HRESULT (WINAPI *Deactivate)(void *);
    HRESULT (WINAPI *CreateDocumentMgr)(void *, void **);
    HRESULT (WINAPI *EnumDocumentMgrs)(void *, void **);
    HRESULT (WINAPI *GetFocus)(void *, void **);
    HRESULT (WINAPI *SetFocus)(void *, void *);
    HRESULT (WINAPI *AssociateFocus)(void *, HWND, void *, void **);
    HRESULT (WINAPI *IsThreadFocus)(void *, BOOL *);
    HRESULT (WINAPI *GetFunctionProvider)(void *, const void *, void **);
    HRESULT (WINAPI *EnumFunctionProviders)(void *, void **);
    HRESULT (WINAPI *GetGlobalCompartment)(void *, void **);
    HRESULT (WINAPI *ActivateEx)(void *, DWORD *, DWORD);
    HRESULT (WINAPI *GetActiveFlags)(void *, DWORD *);
} TfThreadMgrExVtbl;
_Static_assert(sizeof(TfThreadMgrExVtbl) == 16 * sizeof(void *), "ITfThreadMgrEx vtable size");

static fn_TF_CheckThreadInputIdle  g_check_idle        = NULL;
static fn_TF_CreateThreadMgr       g_create_tm         = NULL;
static fn_FindWindowExA            g_find_wnd_ex_a     = NULL;
static fn_SetWindowLongPtrA        g_set_wnd_long_a    = NULL;
static fn_CallWindowProcA          g_call_wnd_proc_a   = NULL;
static fn_DefWindowProcA           g_def_wnd_proc_a    = NULL;
static fn_GetMessageW              g_get_msg_w         = NULL;
static fn_DispatchMessageW         g_dispatch_msg_w    = NULL;
static UINT                        g_idle_msg          = 0u;

static WNDPROC       g_prev_proc       = NULL;
static volatile LONG g_sub_swallow     = 0;
static volatile LONG g_sub_calls       = 0;
static volatile LONG g_sub_wparam_ok   = 0;
static volatile LONG g_sub_reenter_ok  = 0;
static volatile LONG g_sub_event_found = 0;

static void append_nibbles_a(DWORD value, char *dst, size_t *pos, size_t cap) {
    while (value != 0u && *pos + 1u < cap) {
        dst[(*pos)++] = (char)('A' + (value & 0x0Fu));
        value >>= 4;
    }
    if (*pos < cap) {
        dst[*pos] = '\0';
    }
}

static void format_marshal_title(DWORD tid, char *buf, size_t cap) {
    const char prefix[] = "CicMarshalWnd";
    size_t len = sizeof(prefix) - 1u;
    if (len >= cap) {
        if (cap > 0u) buf[0] = '\0';
        return;
    }
    memcpy(buf, prefix, len);
    append_nibbles_a(tid, buf, &len, cap);
}

static void format_idle_event_name(DWORD tid, DWORD token, char *buf, size_t cap) {
    const char prefix[] = "MSCTF.CheckThreadInptIdle.Event.";
    size_t len = sizeof(prefix) - 1u;
    if (len + 2u >= cap) {
        if (cap > 0u) buf[0] = '\0';
        return;
    }
    memcpy(buf, prefix, len);
    append_nibbles_a(tid, buf, &len, cap);
    if (len + 1u < cap) {
        buf[len++] = '.';
    }
    append_nibbles_a(token, buf, &len, cap);
}

static LRESULT CALLBACK guest_marshal_subclass(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (g_idle_msg != 0u && msg == g_idle_msg) {
        InterlockedIncrement(&g_sub_calls);
        if (wp == 0u) {
            InterlockedExchange(&g_sub_wparam_ok, 1);
        }
        DWORD tid = GetCurrentThreadId();
        if (g_check_idle(tid, 0u) == WAIT_OBJECT_0) {
            InterlockedExchange(&g_sub_reenter_ok, 1);
        }
        char ev_name[96];
        format_idle_event_name(tid, (DWORD)(ULONG_PTR)lp, ev_name, sizeof(ev_name));
        HANDLE probe = OpenEventA(TEST_EVENT_ALL_ACCESS, FALSE, ev_name);
        if (probe != NULL) {
            InterlockedExchange(&g_sub_event_found, 1);
            CloseHandle(probe);
        }
        if (InterlockedCompareExchange(&g_sub_swallow, 0, 0) != 0) {
            return 0;
        }
    }
    if (g_prev_proc != NULL) {
        return g_call_wnd_proc_a(g_prev_proc, hwnd, msg, wp, lp);
    }
    return g_def_wnd_proc_a(hwnd, msg, wp, lp);
}

typedef struct {
    HANDLE step_ev;
    HANDLE go_ev;
    DWORD  tid;
    HWND   cur_hwnd;
    int    failed;
} WORKER_CTX;

static void signal_step(WORKER_CTX *ctx, HWND hwnd) {
    ctx->cur_hwnd = hwnd;
    SetEvent(ctx->step_ev);
}

static int wait_go(WORKER_CTX *ctx) {
    return WaitForSingleObject(ctx->go_ev, 5000u) == WAIT_OBJECT_0;
}

static DWORD WINAPI worker_lifecycle(LPVOID param) {
    WORKER_CTX *ctx = (WORKER_CTX *)param;
    ctx->tid = GetCurrentThreadId();
    char title[64];
    format_marshal_title(ctx->tid, title, sizeof(title));

    /* Stage 1: bare thread without TSF ThreadMgr. */
    HWND h0 = g_find_wnd_ex_a(TEST_HWND_MESSAGE, NULL, "CicMarshalWndClass", title);
    if (h0 != NULL) {
        ctx->failed = 1;
        signal_step(ctx, h0);
        return 1u;
    }
    signal_step(ctx, NULL);
    if (!wait_go(ctx)) return 2u;

    /* Stage 2: TF_CreateThreadMgr without Activate produces no marshal HWND. */
    void *tm = NULL;
    if (g_create_tm(&tm) != S_OK || tm == NULL) {
        ctx->failed = 2;
        signal_step(ctx, NULL);
        return 3u;
    }
    const TfThreadMgrExVtbl *vt = *(const TfThreadMgrExVtbl *const *)tm;
    HWND h_unact = g_find_wnd_ex_a(TEST_HWND_MESSAGE, NULL, "CicMarshalWndClass", title);
    if (h_unact != NULL) {
        ctx->failed = 3;
        vt->Release(tm);
        signal_step(ctx, h_unact);
        return 4u;
    }
    signal_step(ctx, NULL);
    if (!wait_go(ctx)) {
        vt->Release(tm);
        return 5u;
    }

    /* Stage 3: Nested Activate + ActivateEx creates one persistent CicMarshalWndClass HWND. */
    DWORD cid1 = 0u, cid2 = 0u;
    if (vt->Activate(tm, &cid1) != S_OK) {
        ctx->failed = 4;
        vt->Release(tm);
        signal_step(ctx, NULL);
        return 6u;
    }
    HWND h1 = g_find_wnd_ex_a(TEST_HWND_MESSAGE, NULL, "CicMarshalWndClass", title);
    if (h1 == NULL) {
        ctx->failed = 5;
        vt->Deactivate(tm);
        vt->Release(tm);
        signal_step(ctx, NULL);
        return 7u;
    }
    if (vt->ActivateEx(tm, &cid2, 0u) != S_OK) {
        ctx->failed = 6;
        vt->Deactivate(tm);
        vt->Release(tm);
        signal_step(ctx, NULL);
        return 8u;
    }
    HWND h2 = g_find_wnd_ex_a(TEST_HWND_MESSAGE, NULL, "CicMarshalWndClass", title);
    if (h2 != h1) {
        ctx->failed = 7;
        vt->Deactivate(tm);
        vt->Deactivate(tm);
        vt->Release(tm);
        signal_step(ctx, NULL);
        return 9u;
    }

    /* Hold without pumping while main tests WAIT_TIMEOUT (0ms and 40ms). */
    signal_step(ctx, h1);
    if (!wait_go(ctx)) {
        vt->Deactivate(tm);
        vt->Deactivate(tm);
        vt->Release(tm);
        return 10u;
    }

    /* Stage 4: Subclass the real CicMarshalWndClass window and enter message pump. */
    g_prev_proc = (WNDPROC)(ULONG_PTR)g_set_wnd_long_a(
        h1, GWLP_WNDPROC, (LONG_PTR)(ULONG_PTR)guest_marshal_subclass);
    if (g_prev_proc == NULL) {
        ctx->failed = 8;
        vt->Deactivate(tm);
        vt->Deactivate(tm);
        vt->Release(tm);
        signal_step(ctx, NULL);
        return 11u;
    }
    signal_step(ctx, h1);

    MSG m;
    while (g_get_msg_w(&m, NULL, 0u, 0u) > 0) {
        if (m.message == WM_WORKER_QUIT) {
            break;
        }
        if (m.message == WM_WORKER_DEACTIVATE) {
            if (vt->Deactivate(tm) != S_OK) {
                ctx->failed = 9;
            }
            HWND cur = g_find_wnd_ex_a(TEST_HWND_MESSAGE, NULL, "CicMarshalWndClass", title);
            signal_step(ctx, cur);
            continue;
        }
        if (m.message == WM_WORKER_ACTIVATE) {
            DWORD cid = 0u;
            if (vt->Activate(tm, &cid) != S_OK) {
                ctx->failed = 10;
            }
            HWND cur = g_find_wnd_ex_a(TEST_HWND_MESSAGE, NULL, "CicMarshalWndClass", title);
            signal_step(ctx, cur);
            continue;
        }
        if (m.message == WM_WORKER_RELEASE_ACTIVE) {
            vt->Release(tm);
            tm = NULL;
            HWND cur = g_find_wnd_ex_a(TEST_HWND_MESSAGE, NULL, "CicMarshalWndClass", title);
            signal_step(ctx, cur);
            break;
        }
        g_dispatch_msg_w(&m);
    }

    if (tm != NULL) {
        vt->Release(tm);
    }
    return ctx->failed ? 20u : 0u;
}

typedef struct {
    DWORD target_tid;
    DWORD timeout_ms;
    DWORD result;
} WAITER_CTX;

static DWORD WINAPI concurrent_waiter(LPVOID param) {
    WAITER_CTX *w = (WAITER_CTX *)param;
    w->result = g_check_idle(w->target_tid, w->timeout_ms);
    return 0u;
}

typedef struct {
    HANDLE ready_ev;
    DWORD  tid;
    HWND   hwnd;
    int    ok;
} LEAKER_CTX;

static DWORD WINAPI worker_exit_while_active(LPVOID param) {
    LEAKER_CTX *ctx = (LEAKER_CTX *)param;
    ctx->tid = GetCurrentThreadId();
    char title[64];
    format_marshal_title(ctx->tid, title, sizeof(title));
    void *tm = NULL;
    if (g_create_tm(&tm) == S_OK && tm != NULL) {
        const TfThreadMgrExVtbl *vt = *(const TfThreadMgrExVtbl *const *)tm;
        DWORD cid = 0u;
        if (vt->Activate(tm, &cid) == S_OK) {
            ctx->hwnd = g_find_wnd_ex_a(TEST_HWND_MESSAGE, NULL, "CicMarshalWndClass", title);
            if (ctx->hwnd != NULL) {
                ctx->ok = 1;
            }
        }
    }
    SetEvent(ctx->ready_ev);
    /* Intentionally exit without Deactivate or Release. */
    return ctx->ok ? 0u : 1u;
}

int main(void) {
    HMODULE k32   = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32   = LoadLibraryW(L"user32.dll");
    HMODULE msctf = LoadLibraryW(L"msctf.dll");
    CHECK(k32 != NULL && u32 != NULL && msctf != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(msctf));

    GET(msctf, fn_TF_CheckThreadInputIdle, TF_CheckThreadInputIdle);
    GET(msctf, fn_TF_CreateThreadMgr, TF_CreateThreadMgr);
    GET(u32, fn_FindWindowExA, FindWindowExA);
    GET(u32, fn_IsWindow, IsWindow);
    GET(u32, fn_GetWindowThreadProcessId, GetWindowThreadProcessId);
    GET(u32, fn_GetClassLongPtrA, GetClassLongPtrA);
    GET(u32, fn_GetClassNameA, GetClassNameA);
    GET(u32, fn_GetWindowLongPtrA, GetWindowLongPtrA);
    GET(u32, fn_SetWindowLongPtrA, SetWindowLongPtrA);
    GET(u32, fn_CallWindowProcA, CallWindowProcA);
    GET(u32, fn_DefWindowProcA, DefWindowProcA);
    GET(u32, fn_SendMessageA, SendMessageA);
    GET(u32, fn_PostThreadMessageW, PostThreadMessageW);
    GET(u32, fn_GetMessageW, GetMessageW);
    GET(u32, fn_DispatchMessageW, DispatchMessageW);
    GET(u32, fn_RegisterWindowMessageA, RegisterWindowMessageA);

    CHECK((void *)pTF_CheckThreadInputIdle != (void *)pTF_CreateThreadMgr);

    g_check_idle        = pTF_CheckThreadInputIdle;
    g_create_tm         = pTF_CreateThreadMgr;
    g_find_wnd_ex_a     = pFindWindowExA;
    g_set_wnd_long_a    = pSetWindowLongPtrA;
    g_call_wnd_proc_a   = pCallWindowProcA;
    g_def_wnd_proc_a    = pDefWindowProcA;
    g_get_msg_w         = pGetMessageW;
    g_dispatch_msg_w    = pDispatchMessageW;
    g_idle_msg          = pRegisterWindowMessageA("MSUIM.Msg.CheckThreadInputIdel");
    CHECK(g_idle_msg != 0u);

    /* Same-thread fast path returns WAIT_OBJECT_0 without altering LastError. */
    DWORD main_tid = GetCurrentThreadId();
    CHECK(main_tid != 0u);
    SetLastError(0x1357u);
    CHECK(pTF_CheckThreadInputIdle(main_tid, 0u) == WAIT_OBJECT_0);
    CHECK(pTF_CheckThreadInputIdle(main_tid, 5000u) == WAIT_OBJECT_0);
    CHECK(GetLastError() == 0x1357u);

    /* Zero and unknown TIDs return WAIT_FAILED. */
    CHECK(pTF_CheckThreadInputIdle(0u, 100u) == WAIT_FAILED);
    CHECK(pTF_CheckThreadInputIdle(0x7FFFFFFEu, 100u) == WAIT_FAILED);

    /* Cross-thread lifecycle, real message pump, timeout, subclass, and teardown. */
    WORKER_CTX wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.step_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    wctx.go_ev   = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(wctx.step_ev != NULL && wctx.go_ev != NULL);

    HANDLE th = CreateThread(NULL, 0, worker_lifecycle, &wctx, 0, NULL);
    CHECK(th != NULL);

    /* Stage 1: bare worker thread -> WAIT_FAILED. */
    CHECK(WaitForSingleObject(wctx.step_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0 && wctx.tid != 0u && wctx.tid != main_tid);
    CHECK(pTF_CheckThreadInputIdle(wctx.tid, 50u) == WAIT_FAILED);
    CHECK(SetEvent(wctx.go_ev));

    /* Stage 2: TF_CreateThreadMgr without Activate -> WAIT_FAILED. */
    CHECK(WaitForSingleObject(wctx.step_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0 && wctx.cur_hwnd == NULL);
    CHECK(pTF_CheckThreadInputIdle(wctx.tid, 50u) == WAIT_FAILED);
    CHECK(SetEvent(wctx.go_ev));

    /* Stage 3: Activated worker (not pumping yet) -> genuine CicMarshalWndClass + WAIT_TIMEOUT. */
    CHECK(WaitForSingleObject(wctx.step_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0 && wctx.cur_hwnd != NULL);
    HWND hwnd_active = wctx.cur_hwnd;
    CHECK(pIsWindow(hwnd_active));
    CHECK(pGetWindowThreadProcessId(hwnd_active, NULL) == wctx.tid);
    CHECK(pGetClassLongPtrA(hwnd_active, GCW_ATOM) != 0u);
    CHECK((DWORD)pGetWindowLongPtrA(hwnd_active, GWL_STYLE) == (WS_POPUP | WS_DISABLED));
    char cls_name[64];
    memset(cls_name, 0, sizeof(cls_name));
    CHECK(pGetClassNameA(hwnd_active, cls_name, (int)sizeof(cls_name)) > 0);
    CHECK(strcmp(cls_name, "CicMarshalWndClass") == 0);

    CHECK(pTF_CheckThreadInputIdle(wctx.tid, 0u) == WAIT_TIMEOUT);
    DWORD t0 = GetTickCount();
    CHECK(pTF_CheckThreadInputIdle(wctx.tid, 40u) == WAIT_TIMEOUT);
    CHECK(GetTickCount() - t0 >= 20u);
    CHECK(SetEvent(wctx.go_ev));

    /* Stage 4: Subclassed pumping worker -> positive completion + event & reentrancy verified. */
    CHECK(WaitForSingleObject(wctx.step_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0);
    InterlockedExchange(&g_sub_swallow, 0);
    InterlockedExchange(&g_sub_wparam_ok, 0);
    InterlockedExchange(&g_sub_reenter_ok, 0);
    InterlockedExchange(&g_sub_event_found, 0);
    CHECK(pTF_CheckThreadInputIdle(wctx.tid, 5000u) == WAIT_OBJECT_0);
    CHECK(g_sub_wparam_ok == 1);
    CHECK(g_sub_reenter_ok == 1);
    CHECK(g_sub_event_found == 1);

    /* Stage 5: Swallowing MSUIM.Msg.CheckThreadInputIdel causes genuine WAIT_TIMEOUT. */
    InterlockedExchange(&g_sub_swallow, 1);
    LONG calls_before = g_sub_calls;
    CHECK(pTF_CheckThreadInputIdle(wctx.tid, 40u) == WAIT_TIMEOUT);
    CHECK(g_sub_calls > calls_before);
    InterlockedExchange(&g_sub_swallow, 0);

    /* Stage 6: Two concurrent cross-thread waiters both succeed via real pump. */
    WAITER_CTX w1 = { wctx.tid, 5000u, WAIT_FAILED };
    WAITER_CTX w2 = { wctx.tid, 5000u, WAIT_FAILED };
    HANDLE wt1 = CreateThread(NULL, 0, concurrent_waiter, &w1, 0, NULL);
    HANDLE wt2 = CreateThread(NULL, 0, concurrent_waiter, &w2, 0, NULL);
    CHECK(wt1 != NULL && wt2 != NULL);
    CHECK(WaitForSingleObject(wt1, 5000u) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(wt2, 5000u) == WAIT_OBJECT_0);
    CHECK(w1.result == WAIT_OBJECT_0 && w2.result == WAIT_OBJECT_0);
    CHECK(CloseHandle(wt1) && CloseHandle(wt2));

    /* Stage 7: Nested Deactivate (2 -> 1) preserves HWND and responsiveness. */
    CHECK(pPostThreadMessageW(wctx.tid, WM_WORKER_DEACTIVATE, 0u, 0));
    CHECK(WaitForSingleObject(wctx.step_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0 && wctx.cur_hwnd == hwnd_active);
    CHECK(pTF_CheckThreadInputIdle(wctx.tid, 5000u) == WAIT_OBJECT_0);

    /* Stage 8: Final Deactivate (1 -> 0) destroys HWND -> WAIT_FAILED. */
    CHECK(pPostThreadMessageW(wctx.tid, WM_WORKER_DEACTIVATE, 0u, 0));
    CHECK(WaitForSingleObject(wctx.step_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0 && wctx.cur_hwnd == NULL);
    CHECK(!pIsWindow(hwnd_active));
    CHECK(pTF_CheckThreadInputIdle(wctx.tid, 50u) == WAIT_FAILED);

    /* Stage 9: Re-activate, then WM_CLOSE destroys marshal HWND -> WAIT_FAILED. */
    CHECK(pPostThreadMessageW(wctx.tid, WM_WORKER_ACTIVATE, 0u, 0));
    CHECK(WaitForSingleObject(wctx.step_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0 && wctx.cur_hwnd != NULL);
    HWND hwnd_re = wctx.cur_hwnd;
    CHECK(pTF_CheckThreadInputIdle(wctx.tid, 5000u) == WAIT_OBJECT_0);
    (void)pSendMessageA(hwnd_re, WM_CLOSE, 0u, 0);
    CHECK(!pIsWindow(hwnd_re));
    CHECK(pTF_CheckThreadInputIdle(wctx.tid, 50u) == WAIT_FAILED);

    /* Stage 10: Re-activate again, then Release while active destroys HWND -> WAIT_FAILED. */
    CHECK(pPostThreadMessageW(wctx.tid, WM_WORKER_ACTIVATE, 0u, 0));
    CHECK(WaitForSingleObject(wctx.step_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0 && wctx.cur_hwnd != NULL);
    HWND hwnd_re2 = wctx.cur_hwnd;
    CHECK(pTF_CheckThreadInputIdle(wctx.tid, 5000u) == WAIT_OBJECT_0);

    CHECK(pPostThreadMessageW(wctx.tid, WM_WORKER_RELEASE_ACTIVE, 0u, 0));
    CHECK(WaitForSingleObject(wctx.step_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(wctx.failed == 0 && wctx.cur_hwnd == NULL);
    CHECK(!pIsWindow(hwnd_re2));

    CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
    DWORD exit_code = 99u;
    CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0u);
    CHECK(CloseHandle(th));
    CHECK(CloseHandle(wctx.step_ev));
    CHECK(CloseHandle(wctx.go_ev));
    CHECK(pTF_CheckThreadInputIdle(wctx.tid, 50u) == WAIT_FAILED);

    /* Stage 11: Thread exiting while TSF manager is still active -> WAIT_FAILED. */
    LEAKER_CTX lctx;
    memset(&lctx, 0, sizeof(lctx));
    lctx.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(lctx.ready_ev != NULL);
    HANDLE th2 = CreateThread(NULL, 0, worker_exit_while_active, &lctx, 0, NULL);
    CHECK(th2 != NULL);
    CHECK(WaitForSingleObject(lctx.ready_ev, 5000u) == WAIT_OBJECT_0);
    CHECK(lctx.ok == 1 && lctx.tid != 0u && lctx.hwnd != NULL);
    CHECK(WaitForSingleObject(th2, 5000u) == WAIT_OBJECT_0);
    CHECK(CloseHandle(th2));
    CHECK(CloseHandle(lctx.ready_ev));
    CHECK(pTF_CheckThreadInputIdle(lctx.tid, 50u) == WAIT_FAILED);

    CHECK(FreeLibrary(msctf));
    CHECK(FreeLibrary(u32));

    puts("PASS zero_idle439");
    return 0;
}
