// Verified Win64 dynamic guest test for private ordinal-only USER32 thread-queue
// merge, shell-frame classification, and mouse-wheel routing APIs
// (user32/u_focus.rs):
// - #2570 SetThreadQueueMergeSetting
// - #2573 IsShellFrameWindow
// - #2575 ForceFocusBasedMouseWheelRouting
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
#ifndef WM_MOUSEWHEEL
#define WM_MOUSEWHEEL 0x020Au
#endif
#ifndef WM_MOUSEHWHEEL
#define WM_MOUSEHWHEEL 0x020Eu
#endif
#ifndef MOUSEEVENTF_WHEEL
#define MOUSEEVENTF_WHEEL 0x0800u
#endif
#ifndef MOUSEEVENTF_HWHEEL
#define MOUSEEVENTF_HWHEEL 0x1000u
#endif
#ifndef WHEEL_DELTA
#define WHEEL_DELTA 120
#endif

typedef BOOL    (WINAPI *SetThreadQueueMergeFn)(DWORD, DWORD);
typedef BOOL    (WINAPI *IsShellFrameWindowFn)(HWND);
typedef BOOL    (WINAPI *ForceFocusWheelFn)(BOOL);
typedef BOOL    (WINAPI *SetModernAppWindowFn)(HWND, HWND);
typedef HWND    (WINAPI *GetModernAppWindowFn)(HWND);
typedef BOOL    (WINAPI *SetProcessWheelModeFn)(DWORD);

typedef ATOM    (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef HWND    (WINAPI *GetDesktopWinFn)(void);
typedef HWND    (WINAPI *SetFocusFn)(HWND);
typedef BOOL    (WINAPI *SetCursorPosFn)(int, int);
typedef UINT    (WINAPI *SendInputFn)(UINT, LPINPUT, int);
typedef BOOL    (WINAPI *PeekMsgWFn)(LPMSG, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *DispatchMsgWFn)(const MSG *);
typedef BOOL    (WINAPI *AttachThreadInputFn)(DWORD, DWORD, BOOL);

static DefWinProcWFn g_def_proc = NULL;
static HWND          g_wheel_target = NULL;
static UINT          g_wheel_msg = 0;

static LRESULT CALLBACK focus_test_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_MOUSEWHEEL || msg == WM_MOUSEHWHEEL) {
        g_wheel_target = hwnd;
        g_wheel_msg = msg;
        return 0;
    }
    return g_def_proc(hwnd, msg, wp, lp);
}

typedef struct {
    PeekMsgWFn peek_fn;
    HANDLE     ready_ev;
    HANDLE     stop_ev;
    DWORD      tid;
} QueueWorkerCtx;

static DWORD WINAPI queue_worker_main(LPVOID arg) {
    QueueWorkerCtx *ctx = (QueueWorkerCtx *)arg;
    MSG msg;
    memset(&msg, 0, sizeof(msg));
    ctx->peek_fn(&msg, NULL, 0, 0, PM_NOREMOVE);
    ctx->tid = GetCurrentThreadId();
    SetEvent(ctx->ready_ev);
    WaitForSingleObject(ctx->stop_ev, 5000);
    return 0;
}

int main(void) {
    HMODULE u32 = LoadLibraryA("user32.dll");
    CHECK(u32 && is_port_builtin(u32));

    // All three implemented APIs must resolve strictly by ordinal and stay absent from name lookup.
    BIND_ORD(u32, 2570, pSetThreadQueueMergeSetting, SetThreadQueueMergeFn);
    BIND_ORD(u32, 2573, pIsShellFrameWindow, IsShellFrameWindowFn);
    BIND_ORD(u32, 2575, pForceFocusBasedMouseWheelRouting, ForceFocusWheelFn);

    CHECK(!GetProcAddress(u32, "SetThreadQueueMergeSetting"));
    CHECK(!GetProcAddress(u32, "IsShellFrameWindow"));
    CHECK(!GetProcAddress(u32, "ForceFocusBasedMouseWheelRouting"));
    CHECK(!GetProcAddress(u32, "#2570"));
    CHECK(!GetProcAddress(u32, "#2573"));
    CHECK(!GetProcAddress(u32, "#2575"));

    // Companion existing ordinal-only providers.
    BIND_ORD(u32, 2568, pSetModernAppWindow, SetModernAppWindowFn);
    BIND_ORD(u32, 2569, pGetModernAppWindow, GetModernAppWindowFn);
    BIND_ORD(u32, 2657, pSetProcessMousewheelRoutingMode, SetProcessWheelModeFn);

    // Companion standard USER32 observers/consumers.
    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, GetDesktopWindow, GetDesktopWinFn);
    BIND(u32, SetFocus, SetFocusFn);
    BIND(u32, SetCursorPos, SetCursorPosFn);
    BIND(u32, SendInput, SendInputFn);
    BIND(u32, PeekMessageW, PeekMsgWFn);
    BIND(u32, DispatchMessageW, DispatchMsgWFn);
    BIND(u32, AttachThreadInput, AttachThreadInputFn);

    g_def_proc = DefWindowProcW;
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = focus_test_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroUFocusCls";
    CHECK(RegisterClassExW(&wc) != 0);

    // -----------------------------------------------------------------------
    // 1. #2570 SetThreadQueueMergeSetting
    // -----------------------------------------------------------------------
    QueueWorkerCtx qctx;
    memset(&qctx, 0, sizeof(qctx));
    qctx.peek_fn = PeekMessageW;
    qctx.ready_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    qctx.stop_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(qctx.ready_ev && qctx.stop_ev);
    HANDLE qth = CreateThread(NULL, 0, queue_worker_main, &qctx, 0, NULL);
    CHECK(qth != NULL);
    CHECK(WaitForSingleObject(qctx.ready_ev, 5000) == WAIT_OBJECT_0);
    DWORD main_tid = GetCurrentThreadId();
    CHECK(qctx.tid != 0 && qctx.tid != main_tid);

    // Invalid flag bits and unknown TID fail with ERROR_INVALID_PARAMETER.
    SetLastError(0);
    CHECK(!pSetThreadQueueMergeSetting(0, 2u) && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!pSetThreadQueueMergeSetting(0, 0x80000000u) && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!pSetThreadQueueMergeSetting(0x7FFFFFFEu, 1u) && GetLastError() == ERROR_INVALID_PARAMETER);

    // tid == 0 disables/enables queue merge on calling thread and enforces AttachThreadInput.
    CHECK(pSetThreadQueueMergeSetting(0, 1u));
    SetLastError(0);
    CHECK(!AttachThreadInput(main_tid, qctx.tid, TRUE) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pSetThreadQueueMergeSetting(0, 0u));
    CHECK(AttachThreadInput(main_tid, qctx.tid, TRUE));
    CHECK(AttachThreadInput(main_tid, qctx.tid, FALSE));

    // Explicit worker TID disables/enables queue merge on worker thread.
    CHECK(pSetThreadQueueMergeSetting(qctx.tid, 1u));
    SetLastError(0);
    CHECK(!AttachThreadInput(main_tid, qctx.tid, TRUE) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pSetThreadQueueMergeSetting(qctx.tid, 0u));
    CHECK(AttachThreadInput(main_tid, qctx.tid, TRUE));
    CHECK(AttachThreadInput(main_tid, qctx.tid, FALSE));

    SetEvent(qctx.stop_ev);
    CHECK(WaitForSingleObject(qth, 5000) == WAIT_OBJECT_0);
    CloseHandle(qth);
    CloseHandle(qctx.ready_ev);
    CloseHandle(qctx.stop_ev);

    // -----------------------------------------------------------------------
    // 2. #2573 IsShellFrameWindow
    // -----------------------------------------------------------------------
    SetLastError(0);
    CHECK(!pIsShellFrameWindow(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!pIsShellFrameWindow((HWND)(ULONG_PTR)0xDEADu) && GetLastError() == ERROR_INVALID_PARAMETER);

    HWND desktop = GetDesktopWindow();
    CHECK(desktop != NULL);
    SetLastError(0x2468u);
    CHECK(!pIsShellFrameWindow(desktop) && GetLastError() == 0x2468u);

    HWND frame = CreateWindowExW(
        0, wc.lpszClassName, L"Frame", WS_POPUP, 10, 10, 120, 80, NULL, NULL, hinst, NULL
    );
    HWND app = CreateWindowExW(
        0, wc.lpszClassName, L"App", WS_POPUP, 20, 20, 100, 60, NULL, NULL, hinst, NULL
    );
    HWND child = CreateWindowExW(
        0, wc.lpszClassName, L"Child", WS_CHILD, 4, 4, 40, 20, frame, NULL, hinst, NULL
    );
    CHECK(frame && app && child);

    SetLastError(0x1357u);
    CHECK(!pIsShellFrameWindow(frame));
    CHECK(!pIsShellFrameWindow(app));
    CHECK(!pIsShellFrameWindow(child));
    CHECK(GetLastError() == 0x1357u);

    // Pairing via #2568 flips IsShellFrameWindow(frame) to TRUE while leaving app/child FALSE.
    CHECK(pSetModernAppWindow(frame, app));
    CHECK(pGetModernAppWindow(frame) == app);
    SetLastError(0x1357u);
    CHECK(pIsShellFrameWindow(frame));
    CHECK(!pIsShellFrameWindow(app));
    CHECK(!pIsShellFrameWindow(child));
    CHECK(GetLastError() == 0x1357u);

    // Clearing pairing restores FALSE without altering LastError.
    CHECK(pSetModernAppWindow(frame, NULL));
    SetLastError(0x1357u);
    CHECK(!pIsShellFrameWindow(frame) && GetLastError() == 0x1357u);

    // Re-pairing then destroying the hosted app auto-prunes the shell-frame state.
    CHECK(pSetModernAppWindow(frame, app));
    CHECK(pIsShellFrameWindow(frame));
    CHECK(DestroyWindow(app));
    SetLastError(0x1357u);
    CHECK(!pIsShellFrameWindow(frame) && GetLastError() == 0x1357u);

    SetLastError(0);
    CHECK(!pIsShellFrameWindow(app) && GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(DestroyWindow(child));
    CHECK(DestroyWindow(frame));
    SetLastError(0);
    CHECK(!pIsShellFrameWindow(frame) && GetLastError() == ERROR_INVALID_PARAMETER);

    // -----------------------------------------------------------------------
    // 3. #2575 ForceFocusBasedMouseWheelRouting
    // -----------------------------------------------------------------------
    HWND w1 = CreateWindowExW(
        0, wc.lpszClassName, L"WheelFocus", WS_POPUP | WS_VISIBLE,
        20, 20, 120, 80, NULL, NULL, hinst, NULL
    );
    HWND w2 = CreateWindowExW(
        0, wc.lpszClassName, L"WheelHover", WS_POPUP | WS_VISIBLE,
        220, 20, 120, 80, NULL, NULL, hinst, NULL
    );
    CHECK(w1 && w2);

    SetFocus(w1);
    CHECK(SetCursorPos(260, 50));

    MSG msg;
    memset(&msg, 0, sizeof(msg));
    while (PeekMessageW(&msg, NULL, WM_MOUSEWHEEL, WM_MOUSEHWHEEL, PM_REMOVE)) {}

    INPUT wi;
    memset(&wi, 0, sizeof(wi));
    wi.type = INPUT_MOUSE;
    wi.mi.dwFlags = MOUSEEVENTF_WHEEL;
    wi.mi.mouseData = (DWORD)WHEEL_DELTA;

    // FALSE enables cursor-hover routing -> WM_MOUSEWHEEL targets hovered w2.
    CHECK(pForceFocusBasedMouseWheelRouting(FALSE));
    g_wheel_target = NULL;
    g_wheel_msg = 0;
    CHECK(SendInput(1, &wi, sizeof(INPUT)) == 1);
    CHECK(PeekMessageW(&msg, NULL, WM_MOUSEWHEEL, WM_MOUSEWHEEL, PM_REMOVE));
    DispatchMessageW(&msg);
    CHECK(g_wheel_target == w2 && g_wheel_msg == WM_MOUSEWHEEL);

    // TRUE forces focus routing -> WM_MOUSEWHEEL targets focused w1.
    CHECK(pForceFocusBasedMouseWheelRouting(TRUE));
    g_wheel_target = NULL;
    g_wheel_msg = 0;
    CHECK(SendInput(1, &wi, sizeof(INPUT)) == 1);
    CHECK(PeekMessageW(&msg, NULL, WM_MOUSEWHEEL, WM_MOUSEWHEEL, PM_REMOVE));
    DispatchMessageW(&msg);
    CHECK(g_wheel_target == w1 && g_wheel_msg == WM_MOUSEWHEEL);

    // Non-1 truthy BOOL normalization (-1) overrides #2657 mode 2 back to focus routing.
    CHECK(pSetProcessMousewheelRoutingMode(2u));
    CHECK(pForceFocusBasedMouseWheelRouting(-1));
    wi.mi.dwFlags = MOUSEEVENTF_HWHEEL;
    g_wheel_target = NULL;
    g_wheel_msg = 0;
    CHECK(SendInput(1, &wi, sizeof(INPUT)) == 1);
    CHECK(PeekMessageW(&msg, NULL, WM_MOUSEHWHEEL, WM_MOUSEHWHEEL, PM_REMOVE));
    DispatchMessageW(&msg);
    CHECK(g_wheel_target == w1 && g_wheel_msg == WM_MOUSEHWHEEL);

    // FALSE routes horizontal wheel back to hovered w2.
    CHECK(pForceFocusBasedMouseWheelRouting(FALSE));
    g_wheel_target = NULL;
    g_wheel_msg = 0;
    CHECK(SendInput(1, &wi, sizeof(INPUT)) == 1);
    CHECK(PeekMessageW(&msg, NULL, WM_MOUSEHWHEEL, WM_MOUSEHWHEEL, PM_REMOVE));
    DispatchMessageW(&msg);
    CHECK(g_wheel_target == w2 && g_wheel_msg == WM_MOUSEHWHEEL);

    // Restore focus-based routing default and clean up windows/class.
    CHECK(pForceFocusBasedMouseWheelRouting(TRUE));
    CHECK(DestroyWindow(w2));
    CHECK(DestroyWindow(w1));
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));
    puts("PASS zero_u_focus");
    return 0;
}
