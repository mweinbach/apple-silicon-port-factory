// Queue-owned CoreMessaging port slots on live windows.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(ord)); \
    CHECK(var)

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_ALREADY_INITIALIZED
#define ERROR_ALREADY_INITIALIZED 1247u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif

typedef HANDLE  (WINAPI *InitIocp2Fn)(HWND, ULONG *);
typedef HANDLE  (WINAPI *GetQueueIocpFn)(void);
typedef ULONG   (WINAPI *Drain2Fn)(HWND);
typedef HRESULT (WINAPI *CreateDqFn)(void **);
typedef HRESULT (WINAPI *EnqueueFn)(void *, void *, BYTE *);
typedef ULONG   (WINAPI *ReleaseFn)(void *);
typedef LONG    (WINAPI *QueryPortFn)(HANDLE, ULONG, ULONG *, ULONG, ULONG *);
typedef ATOM    (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *GetDesktopWinFn)(void);

// Minimal IDispatcherQueueHandler COM callback (IUnknown + Invoke at slot 3).
static LONG g_cb_refs = 1;
static int g_cb_calls = 0;
static DWORD g_cb_tid = 0;

static ULONG WINAPI cb_add_ref(void *self) {
    (void)self;
    return (ULONG)++g_cb_refs;
}

static ULONG WINAPI cb_release(void *self) {
    (void)self;
    return (ULONG)--g_cb_refs;
}

static HRESULT WINAPI cb_invoke(void *self) {
    (void)self;
    g_cb_tid = GetCurrentThreadId();
    ++g_cb_calls;
    return S_OK;
}

static void *g_cb_vtbl[] = { NULL, (void *)cb_add_ref, (void *)cb_release, (void *)cb_invoke };
static void **g_cb_handler = g_cb_vtbl;


typedef struct {
    InitIocp2Fn nt_fn;
    InitIocp2Fn u32_ord_fn;
    HWND        foreign_hwnd;
    HANDLE      res_null_slot;
    DWORD       err_null_slot;
    HANDLE      res_nt;
    DWORD       err_nt;
    ULONG       slot_nt;
    HANDLE      res_ord;
    DWORD       err_ord;
    ULONG       slot_ord;
} ForeignWorkerCtx;

static DWORD WINAPI foreign_worker(LPVOID param) {
    ForeignWorkerCtx *ctx = (ForeignWorkerCtx *)param;

    // NULL slot_out checked before thread-ownership check -> ERROR_INVALID_PARAMETER.
    SetLastError(0);
    ctx->res_null_slot = ctx->nt_fn(ctx->foreign_hwnd, NULL);
    ctx->err_null_slot = GetLastError();

    // Foreign-thread live window with valid slot_out -> ERROR_ACCESS_DENIED, slot untouched.
    ctx->slot_nt = 0x11223344u;
    SetLastError(0);
    ctx->res_nt = ctx->nt_fn(ctx->foreign_hwnd, &ctx->slot_nt);
    ctx->err_nt = GetLastError();

    ctx->slot_ord = 0x55667788u;
    SetLastError(0);
    ctx->res_ord = ctx->u32_ord_fn(ctx->foreign_hwnd, &ctx->slot_ord);
    ctx->err_ord = GetLastError();
    return 0;
}

int main(void) {
    HMODULE k32  = GetModuleHandleA("kernel32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE cm   = LoadLibraryA("coremessaging.dll");
    HMODULE nt   = LoadLibraryA("ntdll.dll");
    CHECK(k32 && w32u && u32 && cm && nt);
    CHECK(is_port_builtin(k32) && is_port_builtin(w32u) && is_port_builtin(u32));
    CHECK(is_port_builtin(cm) && is_port_builtin(nt));


    // Companion USER32 slot #2669 is ordinal-only (-noname).
    CHECK(!GetProcAddress(u32, "InitThreadCoreMessagingIocp2"));
    CHECK(!GetProcAddress(u32, "NtUserInitThreadCoreMessagingIocp2"));

    BIND(w32u, NtUserInitThreadCoreMessagingIocp2, InitIocp2Fn);
    BIND_ORD(u32, 2669, init_iocp2_ord, InitIocp2Fn);
    BIND(w32u, NtUserGetQueueIocp, GetQueueIocpFn);
    BIND(w32u, NtUserDrainThreadCoreMessagingCompletions2, Drain2Fn);
    BIND(cm,   CreateDispatcherQueueForCurrentThread, CreateDqFn);
    BIND(nt,   NtQueryIoCompletion, QueryPortFn);
    BIND(u32,  RegisterClassExW, RegClassExWFn);
    BIND(u32,  UnregisterClassW, UnregClassWFn);
    BIND(u32,  CreateWindowExW, CreateWinExWFn);
    BIND(u32,  DestroyWindow, DestroyWinFn);
    BIND(u32,  DefWindowProcW, DefWinProcWFn);
    BIND(u32,  GetDesktopWindow, GetDesktopWinFn);

    CHECK(NtUserGetQueueIocp() == NULL);

    // 1. Invalid HWND validation runs before slot_out checks.
    ULONG slot = 0xCAFEBABEu;
    InitIocp2Fn fns[2] = { NtUserInitThreadCoreMessagingIocp2, init_iocp2_ord };
    for (int i = 0; i < 2; i++) {
        SetLastError(0);
        CHECK(fns[i](NULL, NULL) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        SetLastError(0);
        CHECK(fns[i](NULL, &slot) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
        CHECK(slot == 0xCAFEBABEu);

        SetLastError(0);
        CHECK(fns[i]((HWND)(uintptr_t)0x00098760u, &slot) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
        CHECK(slot == 0xCAFEBABEu);
    }

    // 2. Desktop HWND: NULL slot_out -> ERROR_INVALID_PARAMETER, valid slot_out -> ERROR_ACCESS_DENIED.
    HWND desktop = GetDesktopWindow();
    CHECK(desktop != NULL);
    for (int i = 0; i < 2; i++) {
        SetLastError(0);
        CHECK(fns[i](desktop, NULL) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(fns[i](desktop, &slot) == NULL);
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(slot == 0xCAFEBABEu);
    }

    // 3. Create 3 owned guest windows + current-thread DispatcherQueue.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.lpfnWndProc   = DefWindowProcW;
    wc.hInstance     = hinst;
    wc.lpszClassName = L"ZeroMin68Cls";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND w0 = CreateWindowExW(0, wc.lpszClassName, L"m0", WS_POPUP, 0, 0, 24, 24, NULL, NULL, hinst, NULL);
    HWND w1 = CreateWindowExW(0, wc.lpszClassName, L"m1", WS_POPUP, 0, 0, 24, 24, NULL, NULL, hinst, NULL);
    HWND w2 = CreateWindowExW(0, wc.lpszClassName, L"m2", WS_POPUP, 0, 0, 24, 24, NULL, NULL, hinst, NULL);
    CHECK(w0 && w1 && w2);

    // 4. Owned window with NULL or read-only slot_out fails cleanly without consuming a slot.
    SetLastError(0);
    CHECK(NtUserInitThreadCoreMessagingIocp2(w0, NULL) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(ro_page != NULL);
    SetLastError(0);
    CHECK(NtUserInitThreadCoreMessagingIocp2(w0, (ULONG *)ro_page) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    // 5. Cross-thread rejection: foreign thread gets ERROR_INVALID_PARAMETER (NULL out)
    //    and ERROR_ACCESS_DENIED (valid out).
    ForeignWorkerCtx wctx;
    memset(&wctx, 0, sizeof(wctx));
    wctx.nt_fn        = NtUserInitThreadCoreMessagingIocp2;
    wctx.u32_ord_fn   = init_iocp2_ord;
    wctx.foreign_hwnd = w0;
    HANDLE th = CreateThread(NULL, 0, foreign_worker, &wctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 10000) == WAIT_OBJECT_0);
    CHECK(CloseHandle(th));
    CHECK(wctx.res_null_slot == NULL && wctx.err_null_slot == ERROR_INVALID_PARAMETER);
    CHECK(wctx.res_nt == NULL && wctx.err_nt == ERROR_ACCESS_DENIED && wctx.slot_nt == 0x11223344u);
    CHECK(wctx.res_ord == NULL && wctx.err_ord == ERROR_ACCESS_DENIED && wctx.slot_ord == 0x55667788u);

    // 6. Enqueue a current-thread DispatcherQueue task, then attach slot 0 via win32u
    //    and slot 1 via user32!#2669; verify LastError preservation, IOCP sharing, and drain.
    void *dq = NULL;
    CHECK(CreateDispatcherQueueForCurrentThread(&dq) == S_OK && dq != NULL);
    void **vt = *(void ***)dq;
    EnqueueFn try_enqueue = (EnqueueFn)vt[7];
    BYTE enqueued = 0;
    CHECK(try_enqueue(dq, &g_cb_handler, &enqueued) == S_OK && enqueued && g_cb_calls == 0);

    ULONG slot0 = 99u;
    SetLastError(0x1357u);
    HANDLE h0 = NtUserInitThreadCoreMessagingIocp2(w0, &slot0);
    CHECK(h0 != NULL && slot0 == 0u && GetLastError() == 0x1357u);

    HANDLE qport = NtUserGetQueueIocp();
    CHECK(qport != NULL);
    ULONG depth = 0;
    CHECK(NtQueryIoCompletion(qport, 0, &depth, sizeof(depth), NULL) == 0 && depth == 1u);

    // Duplicate registration on w0 fails with ERROR_INVALID_PARAMETER.
    ULONG dup_slot = 77u;
    SetLastError(0);
    CHECK(init_iocp2_ord(w0, &dup_slot) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && dup_slot == 77u);

    // Second slot via user32!#2669 returns slot 1 on the same queue IOCP.
    ULONG slot1 = 99u;
    SetLastError(0x2468u);
    HANDLE h1 = init_iocp2_ord(w1, &slot1);
    CHECK(h1 != NULL && slot1 == 1u && GetLastError() == 0x2468u);

    // Duplicate on w1 fails with ERROR_INVALID_PARAMETER.
    SetLastError(0);
    CHECK(NtUserInitThreadCoreMessagingIocp2(w1, &dup_slot) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && dup_slot == 77u);

    // Third live window while both slots are occupied fails with ERROR_ALREADY_INITIALIZED.
    ULONG full_slot = 55u;
    SetLastError(0);
    CHECK(NtUserInitThreadCoreMessagingIocp2(w2, &full_slot) == NULL);
    CHECK(GetLastError() == ERROR_ALREADY_INITIALIZED && full_slot == 55u);

    // Drain executes the enqueued DispatcherQueue task on this thread and clears wake packet.
    CHECK(NtUserDrainThreadCoreMessagingCompletions2(w0) == 1u);
    CHECK(g_cb_calls == 1 && g_cb_refs == 1 && g_cb_tid == GetCurrentThreadId());
    CHECK(NtQueryIoCompletion(h1, 0, &depth, sizeof(depth), NULL) == 0 && depth == 0u);

    // Packet posted to h0 is observed and dequeued on h1 (same underlying queue IOCP).
    CHECK(PostQueuedCompletionStatus(h0, 0x34u, 0x1234u, NULL));
    CHECK(NtQueryIoCompletion(h1, 0, &depth, sizeof(depth), NULL) == 0 && depth == 1u);
    DWORD bytes = 0;
    ULONG_PTR key = 0;
    OVERLAPPED *ov = (OVERLAPPED *)(uintptr_t)1u;
    CHECK(GetQueuedCompletionStatus(h1, &bytes, &key, &ov, 0));
    CHECK(bytes == 0x34u && key == 0x1234u && ov == NULL);
    CHECK(NtQueryIoCompletion(qport, 0, &depth, sizeof(depth), NULL) == 0 && depth == 0u);

    // 7. Destroying w0 reclaims slot 0 so w2 takes slot 0 while w1 remains in slot 1.
    CHECK(DestroyWindow(w0));
    SetLastError(0);
    CHECK(NtUserInitThreadCoreMessagingIocp2(w0, &dup_slot) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    ULONG slot2 = 99u;
    SetLastError(0x7777u);
    HANDLE h2 = NtUserInitThreadCoreMessagingIocp2(w2, &slot2);
    CHECK(h2 != NULL && slot2 == 0u && GetLastError() == 0x7777u);

    SetLastError(0);
    CHECK(init_iocp2_ord(w1, &dup_slot) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    enqueued = 0;
    CHECK(try_enqueue(dq, &g_cb_handler, &enqueued) == S_OK && enqueued);
    CHECK(NtUserDrainThreadCoreMessagingCompletions2(w2) == 1u);
    CHECK(g_cb_calls == 2 && g_cb_refs == 1);

    CHECK(DestroyWindow(w1));
    CHECK(DestroyWindow(w2));
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));
    ((ReleaseFn)vt[2])(dq);
    CHECK(CloseHandle(h0) && CloseHandle(h1) && CloseHandle(h2) && CloseHandle(qport));


    puts("PASS zero_min68");
    return 0;
}
