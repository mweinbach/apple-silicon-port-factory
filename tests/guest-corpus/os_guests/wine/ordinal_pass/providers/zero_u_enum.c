// Verified Win64 dynamic guest test for private ordinal-only USER32 window
// navigation, enumeration, and cursor-clipping APIs (user32/u_enum.rs):
// - #2523 InternalGetWindow
// - #2524 InternalEnumWindows
// - #2525 InternalEnumChildWindows
// - #2526 InternalEnumThreadWindows
// - #2527 InternalEnumDesktopWindows
// - #2534 InternalClipCursor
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
#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef ERROR_INVALID_GW_COMMAND
#define ERROR_INVALID_GW_COMMAND 1443u
#endif

#ifndef GW_ENABLEDPOPUP
#define GW_ENABLEDPOPUP 6u
#endif
#ifndef DESKTOP_WRITEOBJECTS
#define DESKTOP_WRITEOBJECTS 0x0080u
#endif
#ifndef DESKTOP_ALL_ACCESS
#define DESKTOP_ALL_ACCESS 0x000F01FFu
#endif

#define ENUM_CTX_MAGIC 0x55454E554D323532ULL

typedef HWND  (WINAPI *InternalGetWindowFn)(HWND, UINT);
typedef BOOL  (WINAPI *InternalEnumWindowsFn)(WNDENUMPROC, LPARAM);
typedef BOOL  (WINAPI *InternalEnumChildWindowsFn)(HWND, WNDENUMPROC, LPARAM);
typedef BOOL  (WINAPI *InternalEnumThreadWindowsFn)(DWORD, WNDENUMPROC, LPARAM);
typedef BOOL  (WINAPI *InternalEnumDesktopWindowsFn)(HDESK, WNDENUMPROC, LPARAM);
typedef BOOL  (WINAPI *InternalClipCursorFn)(HWND, BOOL, const RECT *);

typedef ATOM    (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *GetDesktopWinFn)(void);
typedef BOOL    (WINAPI *GetWinRectFn)(HWND, RECT *);
typedef BOOL    (WINAPI *ShowWinFn)(HWND, int);
typedef BOOL    (WINAPI *EnableWinFn)(HWND, BOOL);
typedef BOOL    (WINAPI *ClipCursorFn)(const RECT *);
typedef BOOL    (WINAPI *GetClipCursorFn)(RECT *);
typedef HDESK   (WINAPI *GetThreadDeskFn)(DWORD);
typedef HDESK   (WINAPI *CreateDeskWFn)(LPCWSTR, LPCWSTR, const void *, DWORD, ACCESS_MASK, const void *);
typedef HDESK   (WINAPI *OpenDeskWFn)(LPCWSTR, DWORD, BOOL, ACCESS_MASK);
typedef BOOL    (WINAPI *CloseDeskFn)(HDESK);
typedef HWINSTA (WINAPI *GetProcWinStaFn)(void);

typedef struct {
    uint64_t magic;
    HWND     items[64];
    int      count;
    int      stop_after;
    int      bad_magic;
    HWND     destroy_on_first;
    DestroyWinFn destroy_fn;
} EnumCtx;

static void reset_ctx(EnumCtx *ctx) {
    memset(ctx, 0, sizeof(*ctx));
    ctx->magic = ENUM_CTX_MAGIC;
}

static BOOL CALLBACK enum_record_cb(HWND hwnd, LPARAM lp) {
    EnumCtx *ctx = (EnumCtx *)(ULONG_PTR)lp;
    if (!ctx || ctx->magic != ENUM_CTX_MAGIC) {
        if (ctx) ctx->bad_magic = 1;
        return FALSE;
    }
    if (ctx->count < 64) {
        ctx->items[ctx->count] = hwnd;
    }
    ctx->count++;
    if (ctx->count == 1 && ctx->destroy_on_first && ctx->destroy_fn) {
        HWND victim = ctx->destroy_on_first;
        ctx->destroy_on_first = NULL;
        ctx->destroy_fn(victim);
    }
    if (ctx->stop_after > 0 && ctx->count >= ctx->stop_after) {
        return FALSE;
    }
    return TRUE;
}

static int ctx_contains(const EnumCtx *ctx, HWND h) {
    int limit = ctx->count < 64 ? ctx->count : 64;
    for (int i = 0; i < limit; i++) {
        if (ctx->items[i] == h) return 1;
    }
    return 0;
}

typedef struct {
    CreateWinExWFn create_fn;
    DestroyWinFn   destroy_fn;
    LPCWSTR        cls_name;
    HINSTANCE      hinst;
    HANDLE         ready_ev;
    HANDLE         stop_ev;
    DWORD          tid;
    HWND           hwnd;
} WorkerState;

static DWORD WINAPI worker_thread_main(LPVOID arg) {
    WorkerState *st = (WorkerState *)arg;
    st->tid = GetCurrentThreadId();
    st->hwnd = st->create_fn(
        0, st->cls_name, L"WorkerTop", WS_POPUP | WS_VISIBLE,
        45, 45, 110, 70, NULL, NULL, st->hinst, NULL
    );
    SetEvent(st->ready_ev);
    WaitForSingleObject(st->stop_ev, 5000);
    if (st->hwnd) {
        st->destroy_fn(st->hwnd);
    }
    return 0;
}

int main(void) {
    HMODULE u32 = LoadLibraryA("user32.dll");
    CHECK(u32 && is_port_builtin(u32));

    // All six APIs must resolve by exact ordinal and stay absent from name lookup.
    BIND_ORD(u32, 2523, pInternalGetWindow, InternalGetWindowFn);
    BIND_ORD(u32, 2524, pInternalEnumWindows, InternalEnumWindowsFn);
    BIND_ORD(u32, 2525, pInternalEnumChildWindows, InternalEnumChildWindowsFn);
    BIND_ORD(u32, 2526, pInternalEnumThreadWindows, InternalEnumThreadWindowsFn);
    BIND_ORD(u32, 2527, pInternalEnumDesktopWindows, InternalEnumDesktopWindowsFn);
    BIND_ORD(u32, 2534, pInternalClipCursor, InternalClipCursorFn);

    CHECK(!GetProcAddress(u32, "InternalGetWindow"));
    CHECK(!GetProcAddress(u32, "InternalEnumWindows"));
    CHECK(!GetProcAddress(u32, "InternalEnumChildWindows"));
    CHECK(!GetProcAddress(u32, "InternalEnumThreadWindows"));
    CHECK(!GetProcAddress(u32, "InternalEnumDesktopWindows"));
    CHECK(!GetProcAddress(u32, "InternalClipCursor"));
    CHECK(!GetProcAddress(u32, "#2523"));
    CHECK(!GetProcAddress(u32, "#2524"));
    CHECK(!GetProcAddress(u32, "#2525"));
    CHECK(!GetProcAddress(u32, "#2526"));
    CHECK(!GetProcAddress(u32, "#2527"));
    CHECK(!GetProcAddress(u32, "#2534"));

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, GetDesktopWindow, GetDesktopWinFn);
    BIND(u32, GetWindowRect, GetWinRectFn);
    BIND(u32, ShowWindow, ShowWinFn);
    BIND(u32, EnableWindow, EnableWinFn);
    BIND(u32, ClipCursor, ClipCursorFn);
    BIND(u32, GetClipCursor, GetClipCursorFn);
    BIND(u32, GetThreadDesktop, GetThreadDeskFn);
    BIND(u32, CreateDesktopW, CreateDeskWFn);
    BIND(u32, OpenDesktopW, OpenDeskWFn);
    BIND(u32, CloseDesktop, CloseDeskFn);
    BIND(u32, GetProcessWindowStation, GetProcWinStaFn);

    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroUEnumCls";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND desktop = GetDesktopWindow();
    CHECK(desktop != NULL);

    HWND w1 = CreateWindowExW(0, wc.lpszClassName, L"Top1", WS_POPUP | WS_VISIBLE,
                              16, 24, 200, 140, NULL, NULL, hinst, NULL);
    HWND w2 = CreateWindowExW(0, wc.lpszClassName, L"Top2", WS_POPUP | WS_VISIBLE,
                              40, 44, 180, 120, NULL, NULL, hinst, NULL);
    HWND popup = CreateWindowExW(0, wc.lpszClassName, L"OwnedPopup", WS_POPUP | WS_VISIBLE,
                                 50, 50, 90, 60, w1, NULL, hinst, NULL);
    HWND c1 = CreateWindowExW(0, wc.lpszClassName, L"Child1", WS_CHILD | WS_VISIBLE,
                              4, 4, 60, 40, w1, NULL, hinst, NULL);
    HWND c2 = CreateWindowExW(0, wc.lpszClassName, L"Child2", WS_CHILD | WS_VISIBLE,
                              70, 4, 60, 40, w1, NULL, hinst, NULL);
    HWND gc1 = CreateWindowExW(0, wc.lpszClassName, L"GrandChild1", WS_CHILD | WS_VISIBLE,
                               2, 2, 20, 20, c1, NULL, hinst, NULL);
    HWND m1 = CreateWindowExW(0, wc.lpszClassName, L"Msg1", WS_POPUP,
                              0, 0, 10, 10, HWND_MESSAGE, NULL, hinst, NULL);
    HWND m2 = CreateWindowExW(0, wc.lpszClassName, L"Msg2", WS_POPUP,
                              0, 0, 10, 10, HWND_MESSAGE, NULL, hinst, NULL);
    CHECK(w1 && w2 && popup && c1 && c2 && gc1 && m1 && m2);

    // -----------------------------------------------------------------------
    // 1. #2523 InternalGetWindow
    // -----------------------------------------------------------------------
    CHECK(pInternalGetWindow(desktop, GW_CHILD) != NULL);
    SetLastError(0x1357u);
    CHECK(pInternalGetWindow(desktop, GW_HWNDNEXT) == NULL);
    CHECK(pInternalGetWindow(desktop, 99u) == NULL);
    CHECK(GetLastError() == 0x1357u);

    CHECK(pInternalGetWindow(w1, GW_CHILD) == c1);
    CHECK(pInternalGetWindow(c1, GW_CHILD) == gc1);
    CHECK(pInternalGetWindow(gc1, GW_CHILD) == NULL);
    CHECK(pInternalGetWindow(c1, GW_HWNDFIRST) == c1);
    CHECK(pInternalGetWindow(c1, GW_HWNDLAST) == c2);
    CHECK(pInternalGetWindow(c1, GW_HWNDNEXT) == c2);
    CHECK(pInternalGetWindow(c1, GW_HWNDPREV) == NULL);
    CHECK(pInternalGetWindow(c2, GW_HWNDPREV) == c1);
    CHECK(pInternalGetWindow(c2, GW_HWNDNEXT) == NULL);

    CHECK(pInternalGetWindow(m1, GW_HWNDNEXT) == m2);
    CHECK(pInternalGetWindow(m2, GW_HWNDPREV) == m1);

    CHECK(pInternalGetWindow(popup, GW_OWNER) == w1);
    CHECK(pInternalGetWindow(w1, GW_OWNER) == NULL);
    CHECK(pInternalGetWindow(w1, GW_ENABLEDPOPUP) == popup);
    CHECK(pInternalGetWindow(c1, GW_ENABLEDPOPUP) == NULL);
    EnableWindow(popup, FALSE);
    CHECK(pInternalGetWindow(w1, GW_ENABLEDPOPUP) == NULL);
    EnableWindow(popup, TRUE);
    CHECK(pInternalGetWindow(w1, GW_ENABLEDPOPUP) == popup);
    ShowWindow(popup, SW_HIDE);
    CHECK(pInternalGetWindow(w1, GW_ENABLEDPOPUP) == NULL);

    // Negative handles and invalid GW_* command (0x5A3 = 1443).
    SetLastError(0);
    CHECK(pInternalGetWindow(NULL, GW_HWNDNEXT) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(pInternalGetWindow((HWND)(ULONG_PTR)0xDEADu, GW_CHILD) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(pInternalGetWindow(w1, 7u) == NULL);
    CHECK(GetLastError() == ERROR_INVALID_GW_COMMAND);

    // -----------------------------------------------------------------------
    // 2. #2524 InternalEnumWindows
    // -----------------------------------------------------------------------
    EnumCtx ctx;
    reset_ctx(&ctx);
    CHECK(pInternalEnumWindows(enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(!ctx.bad_magic);
    CHECK(ctx_contains(&ctx, w1));
    CHECK(ctx_contains(&ctx, w2));
    CHECK(ctx_contains(&ctx, popup));
    CHECK(!ctx_contains(&ctx, c1));
    CHECK(!ctx_contains(&ctx, m1));

    reset_ctx(&ctx);
    ctx.stop_after = 1;
    CHECK(!pInternalEnumWindows(enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx.count == 1);

    SetLastError(0);
    CHECK(!pInternalEnumWindows(NULL, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // -----------------------------------------------------------------------
    // 3. #2525 InternalEnumChildWindows
    // -----------------------------------------------------------------------
    reset_ctx(&ctx);
    CHECK(pInternalEnumChildWindows(w1, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx.count == 3);
    CHECK(ctx.items[0] == c1 && ctx.items[1] == gc1 && ctx.items[2] == c2);

    reset_ctx(&ctx);
    ctx.stop_after = 2;
    CHECK(!pInternalEnumChildWindows(w1, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx.count == 2);

    // Childless window succeeds with zero visits.
    reset_ctx(&ctx);
    CHECK(pInternalEnumChildWindows(w2, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx.count == 0);

    // NULL parent enumerates top-level; desktop parent enumerates top-level + descendants.
    reset_ctx(&ctx);
    CHECK(pInternalEnumChildWindows(NULL, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx_contains(&ctx, w1) && !ctx_contains(&ctx, c1));

    reset_ctx(&ctx);
    CHECK(pInternalEnumChildWindows(desktop, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx_contains(&ctx, w1) && ctx_contains(&ctx, gc1));

    SetLastError(0);
    CHECK(!pInternalEnumChildWindows((HWND)(ULONG_PTR)0xDEADu, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(!pInternalEnumChildWindows(w1, NULL, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // -----------------------------------------------------------------------
    // 4. #2526 InternalEnumThreadWindows
    // -----------------------------------------------------------------------
    WorkerState ws_ctx;
    memset(&ws_ctx, 0, sizeof(ws_ctx));
    ws_ctx.create_fn = CreateWindowExW;
    ws_ctx.destroy_fn = DestroyWindow;
    ws_ctx.cls_name = wc.lpszClassName;
    ws_ctx.hinst = hinst;
    ws_ctx.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    ws_ctx.stop_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ws_ctx.ready_ev && ws_ctx.stop_ev);
    HANDLE th = CreateThread(NULL, 0, worker_thread_main, &ws_ctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(ws_ctx.ready_ev, 5000) == WAIT_OBJECT_0);
    CHECK(ws_ctx.hwnd != NULL && ws_ctx.tid != 0 && ws_ctx.tid != GetCurrentThreadId());

    DWORD main_tid = GetCurrentThreadId();
    reset_ctx(&ctx);
    CHECK(pInternalEnumThreadWindows(main_tid, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx_contains(&ctx, w1) && ctx_contains(&ctx, w2));
    CHECK(!ctx_contains(&ctx, ws_ctx.hwnd) && !ctx_contains(&ctx, m1));

    reset_ctx(&ctx);
    CHECK(pInternalEnumThreadWindows(ws_ctx.tid, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx.count == 1 && ctx.items[0] == ws_ctx.hwnd);

    // tid == 0 enumerates all top-level windows across threads.
    reset_ctx(&ctx);
    CHECK(pInternalEnumThreadWindows(0, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx_contains(&ctx, w1) && ctx_contains(&ctx, ws_ctx.hwnd));

    // Unknown non-zero TID succeeds with zero visits.
    reset_ctx(&ctx);
    CHECK(pInternalEnumThreadWindows(0x7FFFFFFEu, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx.count == 0);

    reset_ctx(&ctx);
    ctx.stop_after = 1;
    CHECK(!pInternalEnumThreadWindows(main_tid, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx.count == 1);

    SetLastError(0);
    CHECK(!pInternalEnumThreadWindows(main_tid, NULL, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetEvent(ws_ctx.stop_ev);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    CloseHandle(th);
    CloseHandle(ws_ctx.ready_ev);
    CloseHandle(ws_ctx.stop_ev);

    // -----------------------------------------------------------------------
    // 5. #2527 InternalEnumDesktopWindows
    // -----------------------------------------------------------------------
    HDESK cur_desk = GetThreadDesktop(main_tid);
    CHECK(cur_desk != NULL);

    reset_ctx(&ctx);
    CHECK(pInternalEnumDesktopWindows(cur_desk, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx_contains(&ctx, w1) && ctx_contains(&ctx, w2));

    reset_ctx(&ctx);
    CHECK(pInternalEnumDesktopWindows(NULL, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx_contains(&ctx, w1));

    HDESK inactive = CreateDesktopW(L"ZeroUEnumInactiveDesk", NULL, NULL, 0, DESKTOP_ALL_ACCESS, NULL);
    CHECK(inactive != NULL);
    reset_ctx(&ctx);
    CHECK(pInternalEnumDesktopWindows(inactive, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx.count == 0);

    HDESK no_read = CreateDesktopW(L"ZeroUEnumInactiveDesk", NULL, NULL, 0,
                                   DESKTOP_CREATEWINDOW | DESKTOP_WRITEOBJECTS, NULL);
    CHECK(no_read != NULL);
    SetLastError(0);
    CHECK(!pInternalEnumDesktopWindows(no_read, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(CloseDesktop(no_read));
    CHECK(CloseDesktop(inactive));

    SetLastError(0);
    CHECK(!pInternalEnumDesktopWindows((HDESK)(ULONG_PTR)0xDEADu, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    HWINSTA winsta = GetProcessWindowStation();
    CHECK(winsta != NULL);
    SetLastError(0);
    CHECK(!pInternalEnumDesktopWindows((HDESK)winsta, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    SetLastError(0);
    CHECK(!pInternalEnumDesktopWindows(NULL, NULL, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Mid-enumeration destruction skips destroyed sibling.
    reset_ctx(&ctx);
    ctx.destroy_on_first = c2;
    ctx.destroy_fn = DestroyWindow;
    CHECK(pInternalEnumChildWindows(w1, enum_record_cb, (LPARAM)(ULONG_PTR)&ctx));
    CHECK(ctx.count == 2 && ctx.items[0] == c1 && ctx.items[1] == gc1);
    c2 = NULL;

    // -----------------------------------------------------------------------
    // 6. #2534 InternalClipCursor
    // -----------------------------------------------------------------------
    CHECK(ClipCursor(NULL));
    RECT full_vs;
    memset(&full_vs, 0, sizeof(full_vs));
    CHECK(GetClipCursor(&full_vs));

    RECT w1_rect;
    memset(&w1_rect, 0, sizeof(w1_rect));
    CHECK(GetWindowRect(w1, &w1_rect));

    // fClip = TRUE, lpRect = NULL -> clips to hwnd's window rect.
    CHECK(pInternalClipCursor(w1, TRUE, NULL));
    RECT got;
    memset(&got, 0, sizeof(got));
    CHECK(GetClipCursor(&got));
    CHECK(got.left == w1_rect.left && got.top == w1_rect.top &&
          got.right == w1_rect.right && got.bottom == w1_rect.bottom);

    // fClip = TRUE, unaligned custom rect -> clips to custom rect.
    RECT custom = { 12, 18, 112, 118 };
    unsigned char raw_rect[sizeof(RECT) + 3];
    memset(raw_rect, 0, sizeof(raw_rect));
    memcpy(raw_rect + 1, &custom, sizeof(RECT));
    CHECK(pInternalClipCursor(w1, TRUE, (const RECT *)(raw_rect + 1)));
    CHECK(GetClipCursor(&got));
    CHECK(got.left == 12 && got.top == 18 && got.right == 112 && got.bottom == 118);

    // fClip = FALSE, lpRect = NULL -> releases confinement.
    CHECK(pInternalClipCursor(w1, FALSE, NULL));
    CHECK(GetClipCursor(&got));
    CHECK(got.left == full_vs.left && got.top == full_vs.top &&
          got.right == full_vs.right && got.bottom == full_vs.bottom);

    // Negative: fClip = FALSE with non-null rect records ERROR_INVALID_PARAMETER.
    SetLastError(0);
    CHECK(pInternalClipCursor(w1, FALSE, &custom));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Negative: inverted rect fails with ERROR_INVALID_PARAMETER.
    RECT inverted = { 200, 10, 50, 100 };
    SetLastError(0);
    CHECK(!pInternalClipCursor(w1, TRUE, &inverted));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Negative: unreadable pointer fails with ERROR_NOACCESS.
    SetLastError(0);
    CHECK(!pInternalClipCursor(w1, TRUE, (const RECT *)(ULONG_PTR)0x10u));
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Negative: invalid HWND with fClip = TRUE, lpRect = NULL sets
    // ERROR_INVALID_WINDOW_HANDLE and falls back to releasing cursor clip.
    CHECK(pInternalClipCursor(w1, TRUE, &custom));
    SetLastError(0);
    CHECK(pInternalClipCursor((HWND)(ULONG_PTR)0xDEADu, TRUE, NULL));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(GetClipCursor(&got));
    CHECK(got.left == full_vs.left && got.top == full_vs.top &&
          got.right == full_vs.right && got.bottom == full_vs.bottom);

    // Cleanup.
    CHECK(ClipCursor(NULL));
    CHECK(DestroyWindow(gc1));
    CHECK(DestroyWindow(c1));
    CHECK(DestroyWindow(popup));
    CHECK(DestroyWindow(m2));
    CHECK(DestroyWindow(m1));
    CHECK(DestroyWindow(w2));
    CHECK(DestroyWindow(w1));
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));

    puts("PASS zero_u_enum");
    return 0;
}
