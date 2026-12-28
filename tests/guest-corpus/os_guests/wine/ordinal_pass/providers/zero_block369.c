// Dynamic Win64 guest regression for combase.dll!InternalOleModalLoopBlockFn.
//
// Retail PE + PDB evidence:
// - Windows 11 22H2 combase.dll 10.0.22621.317 (ord #511, RVA 0x1d6d90) + PDB:
//   HRESULT WINAPI InternalOleModalLoopBlockFn(void) reads TEB->ReservedForOle
//   (+0x1758) -> pCallCtrl (+0xb0) -> pTopCML (+0x8, CCliModalLoop*) and calls
//   CCliModalLoop::BlockFn(pTopCML, &null_handle, 0, NULL) (RVA 0x211fc).
// - Corroborated identically in Windows 10 10.0.10240.16384 (ord #414, RVA
//   0x164d50, pTopCML at +0x10) and Windows 11 24H2 10.0.26100.863 (ord #512,
//   RVA 0x1aa180, pTopCML at +0x8).
// - CoWaitForMultipleHandles dispatches Classic STA waits via
//   ClassicSTAThreadWaitForHandles (RVA 0x1f1b0), which pushes CCliModalLoop
//   onto pCallCtrl->pTopCML; uninitialized/MTA waits use DefaultWaitForHandles
//   with no CCliModalLoop. Out-of-loop / invalid-state calls are rejected
//   defensively with E_UNEXPECTED (0x8000FFFF) instead of dereferencing NULL.
#undef _WIN32_WINNT
#include "check.h"

#define HR_E_UNEXPECTED                ((HRESULT)0x8000FFFFL)
#define HR_RPC_E_CALL_CANCELED         ((HRESULT)0x80010002L)
#define HR_RPC_E_SERVERCALL_RETRYLATER ((HRESULT)0x8001010AL)
#define HR_RPC_S_CALLPENDING           ((HRESULT)0x80010115L)
#define HR_RPC_S_WAITONTIMER           ((HRESULT)0x80010116L)

#define TEST_COINIT_MULTITHREADED      0x0u
#define TEST_COINIT_APARTMENTTHREADED  0x2u
#define TEST_COWAIT_ALERTABLE          0x2u
#define TEST_COWAIT_DISPATCH_WIN_MSGS  0x10u
#define TEST_CWMO_DISPATCH_WIN_MSGS    0x2u

#define MSG_ENTER_ASYNC_WAIT           (WM_USER + 1u)
#define MSG_INNER_WAKE                 (WM_USER + 2u)
#define MSG_TIMEOUT_TEST               (WM_USER + 3u)
#define MSG_FILTER_CANCEL_TRIGGER      (WM_USER + 4u)
#define MSG_SHOULD_NOT_DISPATCH        (WM_USER + 5u)
#define MSG_IN_FILTER_MSG              (WM_USER + 6u)
#define MSG_NESTED_OUTER               (WM_USER + 7u)
#define MSG_NESTED_INNER               (WM_USER + 8u)
#define MSG_NESTED_OUTER_WAKE          (WM_USER + 9u)
#define MSG_APC_TRIGGER                (WM_USER + 10u)
#define MSG_RECURSE                    (WM_USER + 11u)
#define MSG_UNINIT_TEST                (WM_USER + 12u)

typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, DWORD);
typedef void    (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_CoWaitForMultipleHandles)(DWORD, DWORD, ULONG, HANDLE *, DWORD *);
typedef HRESULT (WINAPI *fn_CoWaitForMultipleObjects)(DWORD, DWORD, ULONG, HANDLE *, DWORD *);
typedef HRESULT (WINAPI *fn_CoRegisterMessageFilter)(void *, void **);
typedef HRESULT (WINAPI *fn_InternalOleModalLoopBlockFn)(void);

static fn_CoInitializeEx             g_co_init = NULL;
static fn_CoUninitialize             g_co_uninit = NULL;
static fn_CoWaitForMultipleHandles   g_co_wait_handles = NULL;
static fn_CoWaitForMultipleObjects   g_co_wait_objects = NULL;
static fn_CoRegisterMessageFilter    g_co_reg_filter = NULL;
static fn_InternalOleModalLoopBlockFn g_block_fn = NULL;

static HANDLE g_outer_event = NULL;
static HWND   g_hwnd = NULL;

// Test 2 state: async worker wakeup + WM_QUIT capture
static volatile HRESULT g_async_block_hr = E_FAIL;
static volatile LONG    g_inner_wake_calls = 0;
static volatile LONG    g_inner_seen_immediately = 0;
static volatile LONG    g_quit_hidden_in_loop = 0;
static volatile WPARAM  g_inner_wparam = 0;
static volatile LPARAM  g_inner_lparam = 0;

// Test 3 state: timeout propagation
static volatile HRESULT g_timeout_hr1 = S_OK;
static volatile HRESULT g_timeout_hr2 = S_OK;

// Test 4 state: IMessageFilter cancellation & re-entrancy guard
typedef struct {
    void **vtbl;
    ULONG  refs;
    ULONG  calls;
    DWORD  mode; // 0 = allow, 1 = cancel, 2 = call block_fn then allow
    HRESULT in_filter_block_hr;
} TestFilter;

static TestFilter       g_filter;
static volatile HRESULT g_cancel_block_hr = S_OK;
static volatile LONG    g_should_not_dispatch_calls = 0;
static volatile LONG    g_in_filter_msg_calls = 0;

// Test 5 state: nested CoWaitForMultipleHandles LIFO stack
static volatile HRESULT g_nested_inner_block_hr = S_OK;
static volatile HRESULT g_nested_inner_wait_hr = S_OK;
static volatile HRESULT g_nested_outer_block_hr = S_OK;
static volatile LONG    g_nested_outer_wake = 0;

// Test 6 state: alertable APC inside InternalOleModalLoopBlockFn
static volatile HRESULT g_apc_block_hr = E_FAIL;
static volatile DWORD   g_apc_ran = 0;

// Test 7 state: recursion depth safety cap
static volatile HRESULT g_recurse_limit_hr = S_OK;
static volatile LONG    g_recurse_depth = 0;

// Test 1b state: MTA alertable APC check
static volatile HRESULT g_mta_apc_block_hr = S_OK;

// Test 8 state: CoUninitialize inside active callback
static volatile HRESULT g_uninit_block_hr = S_OK;
static HANDLE           g_uninit_event = NULL;

static ULONG WINAPI filter_addref(TestFilter *self) {
    return ++self->refs;
}

static ULONG WINAPI filter_release(TestFilter *self) {
    return --self->refs;
}

static DWORD WINAPI filter_message_pending(
    TestFilter *self,
    void *task,
    DWORD elapsed,
    DWORD pending_type
) {
    (void)task;
    (void)elapsed;
    (void)pending_type;
    ++self->calls;
    if (self->mode == 1u) {
        return 0u; // PENDINGMSG_CANCELCALL
    }
    if (self->mode == 2u) {
        self->in_filter_block_hr = g_block_fn();
        return 2u; // PENDINGMSG_WAITDEFPROCESS
    }
    return 2u; // PENDINGMSG_WAITDEFPROCESS
}

static DWORD WINAPI async_poster_thread(LPVOID param) {
    HWND target = (HWND)param;
    Sleep(20);
    PostMessageW(target, MSG_INNER_WAKE, (WPARAM)0x1234u, (LPARAM)0x5678u);
    return 0;
}

static void CALLBACK mta_apc_proc(ULONG_PTR param) {
    (void)param;
    g_mta_apc_block_hr = g_block_fn();
}

static void CALLBACK modal_apc_proc(ULONG_PTR param) {
    *(volatile DWORD *)param = 42u;
}

static LRESULT CALLBACK test_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    switch (msg) {
    case MSG_ENTER_ASYNC_WAIT: {
        HANDLE th = CreateThread(NULL, 0, async_poster_thread, hwnd, 0, NULL);
        if (th == NULL) {
            g_async_block_hr = E_OUTOFMEMORY;
            SetEvent(g_outer_event);
            return 0;
        }
        g_async_block_hr = g_block_fn();
        g_inner_seen_immediately = g_inner_wake_calls;
        MSG peeked;
        g_quit_hidden_in_loop = !PeekMessageW(&peeked, NULL, WM_QUIT, WM_QUIT, PM_NOREMOVE);
        WaitForSingleObject(th, 3000);
        CloseHandle(th);
        return 0;
    }
    case MSG_INNER_WAKE:
        ++g_inner_wake_calls;
        g_inner_wparam = wp;
        g_inner_lparam = lp;
        PostQuitMessage(91);
        SetEvent(g_outer_event);
        return 0;
    case MSG_TIMEOUT_TEST:
        g_timeout_hr1 = g_block_fn();
        g_timeout_hr2 = g_block_fn();
        return 0;
    case MSG_FILTER_CANCEL_TRIGGER:
        g_filter.mode = 1u;
        PostMessageW(hwnd, MSG_SHOULD_NOT_DISPATCH, 0, 0);
        g_cancel_block_hr = g_block_fn();
        return 0;
    case MSG_SHOULD_NOT_DISPATCH:
        ++g_should_not_dispatch_calls;
        return 0;
    case MSG_IN_FILTER_MSG:
        ++g_in_filter_msg_calls;
        SetEvent(g_outer_event);
        return 0;
    case MSG_NESTED_OUTER: {
        HANDLE inner_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
        DWORD inner_idx = 99u;
        if (inner_ev != NULL) {
            PostMessageW(hwnd, MSG_NESTED_INNER, 0, 0);
            g_nested_inner_wait_hr = g_co_wait_handles(
                TEST_COWAIT_DISPATCH_WIN_MSGS, 30u, 1u, &inner_ev, &inner_idx
            );
            CloseHandle(inner_ev);
        }
        PostMessageW(hwnd, MSG_NESTED_OUTER_WAKE, 0, 0);
        g_nested_outer_block_hr = g_block_fn();
        return 0;
    }
    case MSG_NESTED_INNER:
        g_nested_inner_block_hr = g_block_fn();
        return 0;
    case MSG_NESTED_OUTER_WAKE:
        ++g_nested_outer_wake;
        SetEvent(g_outer_event);
        return 0;
    case MSG_APC_TRIGGER:
        QueueUserAPC(modal_apc_proc, GetCurrentThread(), (ULONG_PTR)&g_apc_ran);
        g_apc_block_hr = g_block_fn();
        return 0;
    case MSG_RECURSE:
        if (g_recurse_limit_hr != S_OK) {
            return 0;
        }
        ++g_recurse_depth;
        PostMessageW(hwnd, MSG_RECURSE, 0, 0);
        {
            HRESULT hr = g_block_fn();
            if (hr == HR_E_UNEXPECTED) {
                g_recurse_limit_hr = hr;
                SetEvent(g_outer_event);
            }
        }
        return 0;
    case MSG_UNINIT_TEST:
        g_co_uninit();
        g_uninit_block_hr = g_block_fn();
        SetEvent(g_uninit_event);
        return 0;
    default:
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
}

static DWORD WINAPI uninit_sta_thread(LPVOID param) {
    (void)param;
    if (g_co_init(NULL, TEST_COINIT_APARTMENTTHREADED) != S_OK) {
        return 1u;
    }
    HWND hwnd = CreateWindowExW(
        0, L"ZeroBlock369Class", L"", WS_POPUP, 0, 0, 32, 32,
        NULL, NULL, GetModuleHandleW(NULL), NULL
    );
    if (hwnd == NULL) {
        g_co_uninit();
        return 2u;
    }
    g_uninit_event = CreateEventW(NULL, FALSE, FALSE, NULL);
    if (g_uninit_event == NULL) {
        DestroyWindow(hwnd);
        g_co_uninit();
        return 3u;
    }
    PostMessageW(hwnd, MSG_UNINIT_TEST, 0, 0);
    DWORD idx = 99u;
    HRESULT hr = g_co_wait_handles(
        TEST_COWAIT_DISPATCH_WIN_MSGS, 500u, 1u, &g_uninit_event, &idx
    );
    CloseHandle(g_uninit_event);
    g_uninit_event = NULL;
    DestroyWindow(hwnd);
    return (hr == S_OK && idx == 0u) ? 0u : 4u;
}

int main(void) {
    HMODULE combase = LoadLibraryA("combase.dll");
    CHECK(combase != NULL);

    g_co_init = (fn_CoInitializeEx)(void *)GetProcAddress(combase, "CoInitializeEx");
    g_co_uninit = (fn_CoUninitialize)(void *)GetProcAddress(combase, "CoUninitialize");
    g_co_wait_handles = (fn_CoWaitForMultipleHandles)(void *)GetProcAddress(combase, "CoWaitForMultipleHandles");
    g_co_wait_objects = (fn_CoWaitForMultipleObjects)(void *)GetProcAddress(combase, "CoWaitForMultipleObjects");
    g_co_reg_filter = (fn_CoRegisterMessageFilter)(void *)GetProcAddress(combase, "CoRegisterMessageFilter");
    g_block_fn = (fn_InternalOleModalLoopBlockFn)(void *)GetProcAddress(combase, "InternalOleModalLoopBlockFn");
    CHECK(g_co_init && g_co_uninit && g_co_wait_handles && g_co_wait_objects && g_co_reg_filter && g_block_fn);

    // 1. Defensive invalid-state rejection when no active Classic STA CCliModalLoop exists.
    CHECK(g_block_fn() == HR_E_UNEXPECTED);

    // 1b. MTA thread: both outside wait and inside alertable CoWaitForMultipleHandles APC.
    CHECK(g_co_init(NULL, TEST_COINIT_MULTITHREADED) == S_OK);
    CHECK(g_block_fn() == HR_E_UNEXPECTED);
    {
        HANDLE mta_ev = CreateEventW(NULL, FALSE, FALSE, NULL);
        DWORD mta_idx = 99u;
        CHECK(mta_ev != NULL);
        CHECK(QueueUserAPC(mta_apc_proc, GetCurrentThread(), 0) != 0);
        CHECK(g_co_wait_handles(TEST_COWAIT_ALERTABLE, 200u, 1u, &mta_ev, &mta_idx) == S_OK);
        CHECK(mta_idx == WAIT_IO_COMPLETION);
        CHECK(g_mta_apc_block_hr == HR_E_UNEXPECTED);
        CHECK(CloseHandle(mta_ev));
    }
    g_co_uninit();

    // Classic STA setup (hidden window, no visible UI).
    CHECK(g_co_init(NULL, TEST_COINIT_APARTMENTTHREADED) == S_OK);
    CHECK(g_block_fn() == HR_E_UNEXPECTED);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = test_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroBlock369Class";
    CHECK(RegisterClassExW(&wc) != 0);

    g_hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"", WS_POPUP, 0, 0, 32, 32,
        NULL, NULL, wc.hInstance, NULL
    );
    CHECK(g_hwnd != NULL);

    g_outer_event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(g_outer_event != NULL);

    // 2. Real positive modal guest callback wait: worker thread posts MSG_INNER_WAKE
    //    while InternalOleModalLoopBlockFn is blocked, dispatches WndProc, captures
    //    WM_QUIT(91), and re-posts WM_QUIT(91) on outer CoWaitForMultipleHandles exit.
    DWORD idx = 99u;
    CHECK(PostMessageW(g_hwnd, MSG_ENTER_ASYNC_WAIT, 0, 0));
    CHECK(g_co_wait_handles(TEST_COWAIT_DISPATCH_WIN_MSGS, 3000u, 1u, &g_outer_event, &idx) == S_OK);
    CHECK(idx == 0u);
    CHECK(g_async_block_hr == HR_RPC_S_WAITONTIMER);
    CHECK(g_inner_wake_calls == 1 && g_inner_seen_immediately == 1);
    CHECK(g_inner_wparam == (WPARAM)0x1234u && g_inner_lparam == (LPARAM)0x5678u);
    CHECK(g_quit_hidden_in_loop == 1);
    {
        MSG qmsg;
        CHECK(PeekMessageW(&qmsg, NULL, WM_QUIT, WM_QUIT, PM_REMOVE));
        CHECK(qmsg.message == WM_QUIT && qmsg.wParam == 91u);
    }
    CHECK(g_block_fn() == HR_E_UNEXPECTED);

    // 3. CoWaitForMultipleObjects modal producer + deadline expiry:
    //    InternalOleModalLoopBlockFn sets/returns RPC_E_SERVERCALL_RETRYLATER,
    //    second call does not hang, and outer wait translates to RPC_S_CALLPENDING.
    CHECK(ResetEvent(g_outer_event));
    CHECK(PostMessageW(g_hwnd, MSG_TIMEOUT_TEST, 0, 0));
    idx = 99u;
    CHECK(g_co_wait_objects(TEST_CWMO_DISPATCH_WIN_MSGS, 35u, 1u, &g_outer_event, &idx) == HR_RPC_S_CALLPENDING);
    CHECK(idx == 0u);
    CHECK(g_timeout_hr1 == HR_RPC_E_SERVERCALL_RETRYLATER);
    CHECK(g_timeout_hr2 == HR_RPC_E_SERVERCALL_RETRYLATER);
    CHECK(g_block_fn() == HR_E_UNEXPECTED);

    // 4a. IMessageFilter::MessagePending cancellation inside InternalOleModalLoopBlockFn.
    void *filter_vtbl[6] = {
        NULL,
        (void *)filter_addref,
        (void *)filter_release,
        NULL,
        NULL,
        (void *)filter_message_pending,
    };
    g_filter.vtbl = filter_vtbl;
    g_filter.refs = 1u;
    g_filter.calls = 0u;
    g_filter.mode = 0u;
    g_filter.in_filter_block_hr = E_FAIL;

    void *prev_filter = NULL;
    CHECK(g_co_reg_filter(&g_filter, &prev_filter) == S_OK && prev_filter == NULL && g_filter.refs == 2u);
    CHECK(PostMessageW(g_hwnd, MSG_FILTER_CANCEL_TRIGGER, 0, 0));
    idx = 99u;
    CHECK(g_co_wait_handles(TEST_COWAIT_DISPATCH_WIN_MSGS, 1000u, 1u, &g_outer_event, &idx) == HR_RPC_E_CALL_CANCELED);
    CHECK(g_cancel_block_hr == HR_RPC_E_CALL_CANCELED);
    CHECK(g_should_not_dispatch_calls == 0);
    CHECK(g_filter.calls == 2u);
    {
        MSG leftover;
        CHECK(PeekMessageW(&leftover, g_hwnd, MSG_SHOULD_NOT_DISPATCH, MSG_SHOULD_NOT_DISPATCH, PM_REMOVE));
    }

    // 4b. Re-entrant InternalOleModalLoopBlockFn called from IMessageFilter::MessagePending
    //     pumps the message without infinitely re-entering MessagePending.
    g_filter.calls = 0u;
    g_filter.mode = 2u;
    g_filter.in_filter_block_hr = E_FAIL;
    CHECK(PostMessageW(g_hwnd, MSG_IN_FILTER_MSG, 0, 0));
    idx = 99u;
    CHECK(g_co_wait_handles(TEST_COWAIT_DISPATCH_WIN_MSGS, 1000u, 1u, &g_outer_event, &idx) == S_OK);
    CHECK(idx == 0u);
    CHECK(g_filter.calls == 1u);
    CHECK(g_filter.in_filter_block_hr == HR_RPC_S_WAITONTIMER);
    CHECK(g_in_filter_msg_calls == 1);

    CHECK(g_co_reg_filter(NULL, NULL) == S_OK && g_filter.refs == 1u);

    // 5. Nested CoWaitForMultipleHandles LIFO stack: inner loop expires and pops,
    //    restoring the outer loop for InternalOleModalLoopBlockFn.
    CHECK(ResetEvent(g_outer_event));
    CHECK(PostMessageW(g_hwnd, MSG_NESTED_OUTER, 0, 0));
    idx = 99u;
    CHECK(g_co_wait_handles(TEST_COWAIT_DISPATCH_WIN_MSGS, 3000u, 1u, &g_outer_event, &idx) == S_OK);
    CHECK(idx == 0u);
    CHECK(g_nested_inner_block_hr == HR_RPC_E_SERVERCALL_RETRYLATER);
    CHECK(g_nested_inner_wait_hr == HR_RPC_S_CALLPENDING);
    CHECK(g_nested_outer_block_hr == HR_RPC_S_WAITONTIMER);
    CHECK(g_nested_outer_wake == 1);

    // 6. Alertable APC inside InternalOleModalLoopBlockFn settles active loop to S_OK.
    CHECK(ResetEvent(g_outer_event));
    CHECK(PostMessageW(g_hwnd, MSG_APC_TRIGGER, 0, 0));
    idx = 99u;
    CHECK(g_co_wait_handles(
        TEST_COWAIT_ALERTABLE | TEST_COWAIT_DISPATCH_WIN_MSGS, 1000u, 1u, &g_outer_event, &idx
    ) == S_OK);
    CHECK(g_apc_block_hr == S_OK);
    CHECK(g_apc_ran == 42u);

    // 7. Bounded recursion guard prevents recursive hangs / stack overflow.
    CHECK(ResetEvent(g_outer_event));
    CHECK(PostMessageW(g_hwnd, MSG_RECURSE, 0, 0));
    idx = 99u;
    CHECK(g_co_wait_handles(TEST_COWAIT_DISPATCH_WIN_MSGS, 1000u, 1u, &g_outer_event, &idx) == S_OK);
    CHECK(g_recurse_limit_hr == HR_E_UNEXPECTED);
    CHECK(g_recurse_depth == 17);
    {
        MSG drain;
        while (PeekMessageW(&drain, g_hwnd, MSG_RECURSE, MSG_RECURSE, PM_REMOVE)) {}
    }

    // 8. CoUninitialize during active callback causes defensive E_UNEXPECTED rejection.
    {
        HANDLE th = CreateThread(NULL, 0, uninit_sta_thread, NULL, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 3000u) == WAIT_OBJECT_0);
        DWORD exit_code = 99u;
        CHECK(GetExitCodeThread(th, &exit_code) && exit_code == 0u);
        CHECK(CloseHandle(th));
        CHECK(g_uninit_block_hr == HR_E_UNEXPECTED);
    }

    CHECK(CloseHandle(g_outer_event));
    CHECK(DestroyWindow(g_hwnd));
    g_co_uninit();
    CHECK(FreeLibrary(combase));

    puts("PASS zero_block369");
    return 0;
}
