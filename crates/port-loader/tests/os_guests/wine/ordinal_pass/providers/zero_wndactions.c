// Verified Win64 guest test for win32u!NtUserApplyWindowAction and
// user32!ApplyWindowAction (ordinal #2681) backed by win32u/wndactions.rs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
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
#ifndef ERROR_WINDOW_OF_OTHER_THREAD
#define ERROR_WINDOW_OF_OTHER_THREAD 1408u
#endif

#define WA_WAK_NONE              0x0000u
#define WA_WAK_VISIBILITY        0x0001u
#define WA_WAK_POSITION          0x0002u
#define WA_WAK_SIZE              0x0004u
#define WA_WAK_INSERT_AFTER      0x0008u
#define WA_WAK_ACTIVATE          0x0010u
#define WA_WAK_PLACEMENT_STATE   0x0020u
#define WA_WAK_NORMAL_RECT       0x0040u
#define WA_WAK_MOVE_TO_MONITOR   0x0080u
#define WA_WAK_FIT_TO_MONITOR    0x0100u
#define WA_WAK_DISPLAY_CHANGE    0x0200u
#define WA_WAK_SYSTEM_OPERATION  0x0400u

#define WA_WAM_NONE                   0x0000u
#define WA_WAM_FRAME_BOUNDS           0x0001u
#define WA_WAM_ACTIVATE_FOREGROUND    0x0002u
#define WA_WAM_ACTIVATE_INPUT         0x0004u
#define WA_WAM_ACTIVATE_NO_ZORDER     0x0008u
#define WA_WAM_INSERT_AFTER_NO_OWNER  0x0010u
#define WA_WAM_RESTORE_TO_NORMAL      0x0020u
#define WA_WAM_RESTORE_TO_MAXIMIZED   0x0040u
#define WA_WAM_RESTORE_TO_ARRANGED    0x0080u
#define WA_WAM_WORK_AREA              0x0100u
#define WA_WAM_DPI                    0x0200u
#define WA_WAM_SCALED_TO_MONITOR      0x0400u

#define WA_WPS_NORMAL    0u
#define WA_WPS_MAXIMIZED 1u
#define WA_WPS_MINIMIZED 2u
#define WA_WPS_ARRANGED  3u

#ifndef WPF_RESTORETOMAXIMIZED
#define WPF_RESTORETOMAXIMIZED 0x0002u
#endif

typedef struct {
    UINT32 kinds;
    UINT32 modifiers;
    BOOL   visible;
    POINT  position;
    SIZE   size;
    HWND   insertAfter;
    UINT32 placementState;
    RECT   normalRect;
    RECT   workArea;
    UINT32 dpi;
    POINT  pointOnMonitor;
    UINT32 monitorTopologyId;
} TestWindowAction;

typedef BOOL      (WINAPI *ApplyWindowActionFn)(HWND, TestWindowAction *);
typedef HANDLE    (WINAPI *SetThreadDpiCtxFn)(HANDLE);
typedef UINT      (WINAPI *GetDpiForWindowFn)(HWND);
typedef ATOM      (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL      (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND      (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL      (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT   (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL      (WINAPI *GetWinRectFn)(HWND, RECT *);
typedef BOOL      (WINAPI *HwndBoolFn)(HWND);
typedef BOOL      (WINAPI *GetWinPlacementFn)(HWND, WINDOWPLACEMENT *);
typedef UINT      (WINAPI *GetInternalWinPosFn)(HWND, RECT *, POINT *);
typedef HWND      (WINAPI *GetWindowFn)(HWND, UINT);
typedef HWND      (WINAPI *GetHwndVoidFn)(void);
typedef HWND      (WINAPI *GetDesktopWinFn)(void);

typedef struct {
    ApplyWindowActionFn apply_fn;
    SetThreadDpiCtxFn   set_dpi_fn;
    HWND                target;
    BOOL                result;
    DWORD               err;
} ForeignCallArg;

static DWORD WINAPI foreign_apply_thread(LPVOID param) {
    ForeignCallArg *arg = (ForeignCallArg *)param;
    arg->set_dpi_fn((HANDLE)(INT_PTR)-4);
    TestWindowAction act;
    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_POSITION;
    act.position.x = 12;
    act.position.y = 14;
    SetLastError(0);
    arg->result = arg->apply_fn(arg->target, &act);
    arg->err = GetLastError();
    return 0;
}

int main(void) {
    // Verify Win64 WINDOW_ACTION layout matches Microsoft Learn winuser.h.
    CHECK(sizeof(TestWindowAction) == 96);
    CHECK(offsetof(TestWindowAction, kinds) == 0x00);
    CHECK(offsetof(TestWindowAction, modifiers) == 0x04);
    CHECK(offsetof(TestWindowAction, visible) == 0x08);
    CHECK(offsetof(TestWindowAction, position) == 0x0C);
    CHECK(offsetof(TestWindowAction, size) == 0x14);
    CHECK(offsetof(TestWindowAction, insertAfter) == 0x20);
    CHECK(offsetof(TestWindowAction, placementState) == 0x28);
    CHECK(offsetof(TestWindowAction, normalRect) == 0x2C);
    CHECK(offsetof(TestWindowAction, workArea) == 0x3C);
    CHECK(offsetof(TestWindowAction, dpi) == 0x4C);
    CHECK(offsetof(TestWindowAction, pointOnMonitor) == 0x50);
    CHECK(offsetof(TestWindowAction, monitorTopologyId) == 0x58);

    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u && u32 && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtUserApplyWindowAction, ApplyWindowActionFn);
    BIND(u32, ApplyWindowAction, ApplyWindowActionFn);
    ApplyWindowActionFn apply_ord =
        (ApplyWindowActionFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2681));
    CHECK(apply_ord != NULL);

    BIND(u32, SetThreadDpiAwarenessContext, SetThreadDpiCtxFn);
    BIND(u32, GetDpiForWindow, GetDpiForWindowFn);
    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, GetWindowRect, GetWinRectFn);
    BIND(u32, IsWindowVisible, HwndBoolFn);
    BIND(u32, IsIconic, HwndBoolFn);
    BIND(u32, IsZoomed, HwndBoolFn);
    BIND(u32, GetWindowPlacement, GetWinPlacementFn);
    BIND(u32, GetInternalWindowPos, GetInternalWinPosFn);
    BIND(u32, GetWindow, GetWindowFn);
    BIND(u32, GetActiveWindow, GetHwndVoidFn);
    BIND(u32, GetForegroundWindow, GetHwndVoidFn);
    BIND(u32, GetDesktopWindow, GetDesktopWinFn);

    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroWndActionsCls";
    CHECK(RegisterClassExW(&wc) != 0);

    // Non-Per-Monitor window and thread must be rejected with ERROR_NOT_SUPPORTED.
    HANDLE prev_dpi = SetThreadDpiAwarenessContext((HANDLE)(INT_PTR)-2);
    CHECK(prev_dpi != NULL);
    HWND sys_wnd = CreateWindowExW(
        0, wc.lpszClassName, L"SysWnd", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        10, 10, 180, 120, NULL, NULL, hinst, NULL
    );
    CHECK(sys_wnd != NULL);

    TestWindowAction act;
    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_POSITION;
    act.position.x = 30;
    act.position.y = 30;
    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(sys_wnd, &act));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    // Switch to Per-Monitor Aware V2 and create PMv2 test windows.
    CHECK(SetThreadDpiAwarenessContext((HANDLE)(INT_PTR)-4) != NULL);
    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(sys_wnd, &act));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    HWND w1 = CreateWindowExW(
        0, wc.lpszClassName, L"PMWnd1", WS_OVERLAPPEDWINDOW,
        20, 20, 200, 140, NULL, NULL, hinst, NULL
    );
    HWND w2 = CreateWindowExW(
        0, wc.lpszClassName, L"PMWnd2", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        240, 20, 200, 140, NULL, NULL, hinst, NULL
    );
    HWND child = CreateWindowExW(
        0, wc.lpszClassName, L"Child", WS_CHILD | WS_VISIBLE,
        5, 5, 60, 40, w2, NULL, hinst, NULL
    );
    HWND msg_only = CreateWindowExW(
        0, wc.lpszClassName, L"MsgOnly", 0,
        0, 0, 0, 0, HWND_MESSAGE, NULL, hinst, NULL
    );
    CHECK(w1 != NULL && w2 != NULL && child != NULL && msg_only != NULL);

    // Negative handle, pointer, thread, and descriptor checks.
    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(NULL, &act));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(!NtUserApplyWindowAction((HWND)(ULONG_PTR)0xDEADu, &act));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(GetDesktopWindow(), &act));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(msg_only, &act));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(child, &act));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(w1, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(w1, (TestWindowAction *)(ULONG_PTR)0x10u));
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Foreign-thread rejection.
    ForeignCallArg farg;
    farg.apply_fn = NtUserApplyWindowAction;
    farg.set_dpi_fn = SetThreadDpiAwarenessContext;
    farg.target = w1;
    farg.result = TRUE;
    farg.err = 0;
    HANDLE th = CreateThread(NULL, 0, foreign_apply_thread, &farg, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    CloseHandle(th);
    CHECK(!farg.result);
    CHECK(farg.err == ERROR_WINDOW_OF_OTHER_THREAD);

    // Reject system-only, unknown flags, invalid states, negative size, bad insertAfter.
    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_SYSTEM_OPERATION;
    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(w1, &act));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_PLACEMENT_STATE;
    act.placementState = WA_WPS_ARRANGED; // missing WAK_POSITION | WAK_SIZE
    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(w1, &act));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_PLACEMENT_STATE;
    act.modifiers = WA_WAM_RESTORE_TO_ARRANGED;
    act.placementState = WA_WPS_MINIMIZED;
    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(w1, &act));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_SIZE;
    act.size.cx = -5;
    act.size.cy = 100;
    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(w1, &act));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_INSERT_AFTER;
    act.insertAfter = w1;
    SetLastError(0);
    CHECK(!NtUserApplyWindowAction(w1, &act));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Positive 1: unaligned buffer via NtUserApplyWindowAction (show + move + resize + foreground).
    BYTE unaligned_buf[sizeof(TestWindowAction) + 8];
    memset(unaligned_buf, 0, sizeof(unaligned_buf));
    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_VISIBILITY | WA_WAK_POSITION | WA_WAK_SIZE | WA_WAK_ACTIVATE;
    act.modifiers = WA_WAM_FRAME_BOUNDS | WA_WAM_ACTIVATE_FOREGROUND;
    act.visible = TRUE;
    act.position.x = 90;
    act.position.y = 80;
    act.size.cx = 300;
    act.size.cy = 190;
    memcpy(unaligned_buf + 1, &act, sizeof(act));
    CHECK(NtUserApplyWindowAction(w1, (TestWindowAction *)(unaligned_buf + 1)));
    CHECK(IsWindowVisible(w1));
    CHECK(GetForegroundWindow() == w1);
    RECT rc;
    CHECK(GetWindowRect(w1, &rc));
    CHECK(rc.left == 90 && rc.top == 80 && rc.right == 390 && rc.bottom == 270);

    // Positive 2: Z-order placement via user32!ApplyWindowAction (named + ordinal #2681).
    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_INSERT_AFTER;
    act.modifiers = WA_WAM_INSERT_AFTER_NO_OWNER;
    act.insertAfter = w2;
    CHECK(ApplyWindowAction(w1, &act));
    CHECK(GetWindow(w2, GW_HWNDNEXT) == w1);
    CHECK(GetWindow(w1, GW_HWNDPREV) == w2);

    // Activate input without changing Z-order via ordinal #2681.
    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_ACTIVATE;
    act.modifiers = WA_WAM_ACTIVATE_INPUT | WA_WAM_ACTIVATE_NO_ZORDER;
    CHECK(apply_ord(w1, &act));
    CHECK(GetActiveWindow() == w1);
    CHECK(GetWindow(w2, GW_HWNDNEXT) == w1);

    // Positive 3: maximize -> minimize with WAM_RESTORE_TO_MAXIMIZED & WAK_NORMAL_RECT -> restore.
    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_PLACEMENT_STATE;
    act.placementState = WA_WPS_MAXIMIZED;
    CHECK(NtUserApplyWindowAction(w1, &act));
    CHECK(IsZoomed(w1));

    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_PLACEMENT_STATE | WA_WAK_NORMAL_RECT;
    act.modifiers = WA_WAM_RESTORE_TO_MAXIMIZED;
    act.placementState = WA_WPS_MINIMIZED;
    act.normalRect.left = 70;
    act.normalRect.top = 75;
    act.normalRect.right = 350;
    act.normalRect.bottom = 255;
    CHECK(NtUserApplyWindowAction(w1, &act));
    CHECK(IsIconic(w1));
    WINDOWPLACEMENT wp;
    memset(&wp, 0, sizeof(wp));
    wp.length = sizeof(wp);
    CHECK(GetWindowPlacement(w1, &wp));
    CHECK((wp.flags & WPF_RESTORETOMAXIMIZED) != 0);
    RECT internal_rc;
    memset(&internal_rc, 0, sizeof(internal_rc));
    CHECK(GetInternalWindowPos(w1, &internal_rc, NULL) != 0);
    CHECK(internal_rc.left == 70 && internal_rc.top == 75 &&
          internal_rc.right == 350 && internal_rc.bottom == 255);

    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_PLACEMENT_STATE;
    act.placementState = WA_WPS_NORMAL;
    CHECK(NtUserApplyWindowAction(w1, &act));
    CHECK(!IsIconic(w1) && !IsZoomed(w1));
    CHECK(GetWindowRect(w1, &rc));
    CHECK(rc.left == 70 && rc.top == 75 && rc.right == 350 && rc.bottom == 255);

    // Positive 4: WPS_ARRANGED + fit-to-monitor with workArea + WAM_DPI.
    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_PLACEMENT_STATE | WA_WAK_POSITION | WA_WAK_SIZE | WA_WAK_FIT_TO_MONITOR;
    act.modifiers = WA_WAM_WORK_AREA;
    act.placementState = WA_WPS_ARRANGED;
    act.position.x = 700;
    act.position.y = 600;
    act.size.cx = 480;
    act.size.cy = 140;
    act.workArea.left = 60;
    act.workArea.top = 50;
    act.workArea.right = 460;
    act.workArea.bottom = 350;
    CHECK(ApplyWindowAction(w1, &act));
    CHECK(GetWindowRect(w1, &rc));
    CHECK(rc.left == 60 && rc.top == 210 && rc.right == 460 && rc.bottom == 350);

    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_DISPLAY_CHANGE;
    act.modifiers = WA_WAM_DPI | WA_WAM_SCALED_TO_MONITOR;
    act.dpi = 144;
    act.monitorTopologyId = 1;
    CHECK(NtUserApplyWindowAction(w1, &act));
    CHECK(GetDpiForWindow(w1) == 144);

    // Positive 5: hide via WAK_VISIBILITY and confirm placement change preserves hidden state.
    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_VISIBILITY;
    act.visible = FALSE;
    CHECK(NtUserApplyWindowAction(w1, &act));
    CHECK(!IsWindowVisible(w1));

    memset(&act, 0, sizeof(act));
    act.kinds = WA_WAK_PLACEMENT_STATE;
    act.placementState = WA_WPS_MAXIMIZED;
    CHECK(NtUserApplyWindowAction(w1, &act));
    CHECK(IsZoomed(w1) && !IsWindowVisible(w1));

    CHECK(DestroyWindow(msg_only));
    CHECK(DestroyWindow(w1));
    CHECK(DestroyWindow(w2));
    CHECK(DestroyWindow(sys_wnd));
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));
    SetThreadDpiAwarenessContext(prev_dpi);

    puts("PASS zero_wndactions");
    return 0;
}
