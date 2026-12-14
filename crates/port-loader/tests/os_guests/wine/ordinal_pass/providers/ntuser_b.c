// Win64 guest coverage for win32u.dll ntuser_b verified NtUser* syscalls.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define BIND(mod, name, type) type name = (type)(void *)GetProcAddress(mod, #name); CHECK(name)

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    DWORD Pad;
    PWSTR Buffer;
} UnicodeStr64;
_Static_assert(sizeof(UnicodeStr64) == 16, "Win64 UNICODE_STRING");

typedef struct {
    WORD wVk;
    WORD wScan;
    DWORD dwFlags;
    DWORD time;
    DWORD pad;
    ULONG_PTR dwExtraInfo;
} KeybdInput64;
_Static_assert(sizeof(KeybdInput64) == 24, "Win64 KEYBDINPUT");

typedef struct {
    LONG dx;
    LONG dy;
    DWORD mouseData;
    DWORD dwFlags;
    DWORD time;
    DWORD pad;
    ULONG_PTR dwExtraInfo;
} MouseInput64;
_Static_assert(sizeof(MouseInput64) == 32, "Win64 MOUSEINPUT");

typedef BOOL (WINAPI *HwndBoolFn)(HWND);
typedef BOOL (WINAPI *HwndHwndBoolFn)(HWND, HWND);
typedef BOOL (WINAPI *HwndPtBoolFn)(HWND, POINT *);
typedef BOOL (WINAPI *TransformPtFn)(POINT *, HANDLE, HANDLE, HMONITOR);
typedef BOOL (WINAPI *TransformRcFn)(RECT *, HANDLE, HANDLE, HMONITOR);
typedef BOOL (WINAPI *SetWindowRgnExFn)(HWND, HRGN, DWORD);
typedef BOOL (WINAPI *HwndU32BoolFn)(HWND, DWORD);
typedef BOOL (WINAPI *HwndRgnBoolFn)(HWND, HRGN);
typedef BOOL (WINAPI *SwitchWndFn)(HWND, BOOL);
typedef BOOL (WINAPI *SetProp2Fn)(HWND, const UnicodeStr64 *, HANDLE);
typedef BOOL (WINAPI *SuppressDispFn)(HWND, LONG);
typedef BOOL (WINAPI *SbGetParmsFn)(HWND, int, void *, void *);
typedef DWORD (WINAPI *PaintMenuBarFn)(HWND, HDC, LONG, LONG, LONG, LONG);
typedef BOOL (WINAPI *MenuBoolFn)(HMENU);
typedef HWND (WINAPI *HungFromGhostFn)(HWND);
typedef BOOL (WINAPI *InjectKbdFn)(const void *, DWORD);
typedef BOOL (WINAPI *InjectMouseFn)(const void *, DWORD);
typedef BOOL (WINAPI *InjectPtrFn)(HANDLE, const void *, DWORD);
typedef BOOL (WINAPI *RemoveInjFn)(HANDLE);
typedef BOOL (WINAPI *ModTouchFn)(HWND, DWORD, BOOL);
typedef BOOL (WINAPI *VoidBoolFn)(void);
typedef HHOOK (WINAPI *SetHookAwFn)(int, HOOKPROC, BOOL);
typedef BOOL (WINAPI *RealGetMsgFn)(MSG *, HWND, UINT, UINT, UINT, BOOL);
typedef BOOL (WINAPI *WaitMsgExFn)(DWORD, DWORD);
typedef DWORD (WINAPI *YieldTaskFn)(void);
typedef BOOL (WINAPI *ShutdownCreate3Fn)(HWND, LPWSTR, DWORD);
typedef HDESK (WINAPI *OpenThreadDeskFn)(DWORD, DWORD, BOOL, ACCESS_MASK);
typedef BOOL (WINAPI *RegSysThreadFn)(DWORD);
typedef BOOL (WINAPI *QueueMergeFn)(DWORD, DWORD);
typedef DWORD (WINAPI *RemoteStateFn)(void);
typedef BOOL (WINAPI *QueueAttachedFn)(DWORD);
typedef BOOL (WINAPI *QuerySendMsgFn)(MSG *);

typedef HANDLE (WINAPI *SetThreadDpiCtxFn)(HANDLE);
typedef LRESULT (WINAPI *EnableChildDpiFn)(HWND, BOOL);
typedef BOOL (WINAPI *EnableGdiDpiFn)(HWND, BOOL);
typedef BOOL (WINAPI *IsTouchFn)(HWND, PULONG);
typedef BOOL (WINAPI *ShutdownQueryFn)(HWND, LPWSTR, DWORD *);
typedef HANDLE (WINAPI *CreateSynthPtrFn)(DWORD, DWORD, DWORD);
typedef HWND (WINAPI *ImmDefaultWndFn)(HWND);
typedef HDC (WINAPI *CreateCompatDcFn)(HDC);
typedef HBITMAP (WINAPI *CreateCompatBmpFn)(HDC, int, int);
typedef HRGN (WINAPI *CreateRectRgnFn)(int, int, int, int);
typedef HGDIOBJ (WINAPI *SelectObjFn)(HDC, HGDIOBJ);
typedef BOOL (WINAPI *DeleteObjFn)(HGDIOBJ);
typedef BOOL (WINAPI *DeleteDcFn)(HDC);

static int (*c_handler)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *);
static volatile unsigned stub_seen;
static volatile ULONG_PTR stub_mod_arg, stub_sym_arg;
static volatile DWORD stub_code, stub_flags, stub_nparams;
static FARPROC target_stub;

extern int invoke_ntuser_b_stub(void);
__asm__(".text\n.p2align 4\n.globl invoke_ntuser_b_stub\n.seh_proc invoke_ntuser_b_stub\n"
        "invoke_ntuser_b_stub:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler inspect_ntuser_b_stub,@except,@unwind\n.seh_endprologue\n"
        "ntub_begin:\n callq *target_stub(%rip)\n nop\n"
        "ntub_end:\n xorl %eax,%eax\n jmp ntub_ret\n"
        "ntub_caught:\n movl $1,%eax\n"
        "ntub_ret:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 1\n.rva ntub_begin,ntub_end\n.long 1\n.rva ntub_caught\n"
        ".text\n.seh_endproc\n");

__attribute__((used, noinline)) int inspect_ntuser_b_stub(
    EXCEPTION_RECORD *rec, void *frame, CONTEXT *ctx, DISPATCHER_CONTEXT *dc
) {
    if (!(rec->ExceptionFlags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND))) {
        ++stub_seen;
        stub_code = rec->ExceptionCode;
        stub_flags = rec->ExceptionFlags;
        stub_nparams = rec->NumberParameters;
        stub_mod_arg = rec->ExceptionInformation[0];
        stub_sym_arg = rec->ExceptionInformation[1];
    }
    return c_handler(rec, frame, ctx, dc);
}

static int verify_blocked_stub(HMODULE nt, const char *name) {
    unsigned before = stub_seen;
    target_stub = GetProcAddress(nt, name);
    CHECK(target_stub && invoke_ntuser_b_stub() == 1);
    CHECK(stub_seen == before + 1);
    CHECK(stub_code == 0x80000100u && stub_flags == EXCEPTION_NONCONTINUABLE && stub_nparams == 2);
    CHECK(!IS_INTRESOURCE(stub_mod_arg) && !strcmp((const char *)stub_mod_arg, "win32u"));
    CHECK(!IS_INTRESOURCE(stub_sym_arg) && !strcmp((const char *)stub_sym_arg, name));
    return 0;
}

typedef struct {
    HWND hwnd;
    HwndBoolFn destroy_fn;
    BOOL result;
    DWORD err;
} ForeignShutdownCtx;

static DWORD WINAPI foreign_shutdown_worker(LPVOID arg) {
    ForeignShutdownCtx *c = (ForeignShutdownCtx *)arg;
    c->result = c->destroy_fn(c->hwnd);
    c->err = GetLastError();
    return 0;
}

static LRESULT CALLBACK dummy_hook(int code, WPARAM wp, LPARAM lp) {
    return CallNextHookEx(NULL, code, wp, lp);
}

static volatile LONG g_disp_changes;
static LRESULT CALLBACK disp_watch_wndproc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_DISPLAYCHANGE) {
        InterlockedIncrement(&g_disp_changes);
    }
    return DefWindowProcW(h, m, w, l);
}

typedef struct {
    HANDLE ready;
    HANDLE stop;
    DWORD tid;
} QueueWorkerCtx;

static DWORD WINAPI queue_merge_worker(LPVOID arg) {
    QueueWorkerCtx *c = (QueueWorkerCtx *)arg;
    MSG m;
    PeekMessageW(&m, NULL, 0, 0, PM_NOREMOVE);
    c->tid = GetCurrentThreadId();
    SetEvent(c->ready);
    WaitForSingleObject(c->stop, 5000);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"win32u.dll");
    HMODULE u = LoadLibraryW(L"user32.dll");
    HMODULE g = LoadLibraryW(L"gdi32.dll");
    HMODULE imm = LoadLibraryW(L"imm32.dll");
    HMODULE vc = LoadLibraryW(L"vcruntime140.dll");
    CHECK(nt && u && g && imm && vc);
    c_handler = (void *)GetProcAddress(vc, "__C_specific_handler");
    CHECK(c_handler);

    // Bind all 50 implemented win32u.dll syscalls in ntuser_b.
    BIND(nt, NtUserIsTopLevelWindow, HwndBoolFn);
    BIND(nt, NtUserIsNonClientDpiScalingEnabled, HwndBoolFn);
    BIND(nt, NtUserIsWindowBroadcastingDpiToChildren, HwndBoolFn);
    BIND(nt, NtUserIsWindowGDIScaledDpiMessageEnabled, HwndBoolFn);
    BIND(nt, NtUserLogicalToPhysicalDpiPointForWindow, HwndPtBoolFn);
    BIND(nt, NtUserPhysicalToLogicalDpiPointForWindow, HwndPtBoolFn);
    BIND(nt, NtUserTransformPoint, TransformPtFn);
    BIND(nt, NtUserTransformRect, TransformRcFn);
    BIND(nt, NtUserInheritWindowMonitor, HwndHwndBoolFn);
    BIND(nt, NtUserSetWindowRgnEx, SetWindowRgnExFn);
    BIND(nt, NtUserRedrawFrame, HwndBoolFn);
    BIND(nt, NtUserRedrawFrameAndHook, HwndBoolFn);
    BIND(nt, NtUserRedrawTitle, HwndU32BoolFn);
    BIND(nt, NtUserUpdateClientRect, HwndBoolFn);
    BIND(nt, NtUserUpdateWindows, HwndRgnBoolFn);
    BIND(nt, NtUserSwitchToThisWindow, SwitchWndFn);
    BIND(nt, NtUserSetVisible, HwndU32BoolFn);
    BIND(nt, NtUserSetChildWindowNoActivate, HwndBoolFn);
    BIND(nt, NtUserSetProp2, SetProp2Fn);
    BIND(nt, NtUserSuppressWindowDisplayChange, SuppressDispFn);
    BIND(nt, NtUserIsWindowDisplayChangeSuppressed, HwndBoolFn);
    BIND(nt, NtUserSBGetParms, SbGetParmsFn);
    BIND(nt, NtUserPaintMenuBar, PaintMenuBarFn);
    BIND(nt, NtUserSetSysMenu, HwndBoolFn);
    BIND(nt, NtUserSetDialogSystemMenu, HwndBoolFn);
    BIND(nt, NtUserSetMenuFlagRtoL, MenuBoolFn);
    BIND(nt, NtUserRegisterGhostWindow, HwndHwndBoolFn);
    BIND(nt, NtUserHungWindowFromGhostWindow, HungFromGhostFn);
    BIND(nt, NtUserGhostWindowFromHungWindow, HungFromGhostFn);
    BIND(nt, NtUserSetImeOwnerWindow, HwndHwndBoolFn);
    BIND(nt, NtUserInjectKeyboardInput, InjectKbdFn);
    BIND(nt, NtUserInjectMouseInput, InjectMouseFn);
    BIND(nt, NtUserInjectPointerInput, InjectPtrFn);
    BIND(nt, NtUserRemoveInjectionDevice, RemoveInjFn);
    BIND(nt, NtUserModifyWindowTouchCapability, ModTouchFn);
    BIND(nt, NtUserIsMouseInputEnabled, VoidBoolFn);
    BIND(nt, NtUserSetWindowsHookAW, SetHookAwFn);
    BIND(nt, NtUserRealInternalGetMessage, RealGetMsgFn);
    BIND(nt, NtUserRealWaitMessageEx, WaitMsgExFn);
    BIND(nt, NtUserWaitAvailableMessageEx, WaitMsgExFn);
    BIND(nt, NtUserYieldTask, YieldTaskFn);
    BIND(nt, NtUserZapActiveAndFocus, VoidBoolFn);
    BIND(nt, NtUserShutdownBlockReasonCreate, ShutdownCreate3Fn);
    BIND(nt, NtUserShutdownReasonDestroy, HwndBoolFn);
    BIND(nt, NtUserOpenThreadDesktop, OpenThreadDeskFn);
    BIND(nt, NtUserRegisterSystemThread, RegSysThreadFn);
    BIND(nt, NtUserSetThreadQueueMergeSetting, QueueMergeFn);
    BIND(nt, NtUserRegisterForTooltipDismissNotification, HwndU32BoolFn);
    BIND(nt, NtUserRemoteConnectState, RemoteStateFn);
    BIND(nt, NtUserThreadMessageQueueAttached, QueueAttachedFn);
    BIND(nt, NtUserQuerySendMessage, QuerySendMsgFn);

    // Helper bindings.
    BIND(u, SetThreadDpiAwarenessContext, SetThreadDpiCtxFn);
    BIND(u, EnableNonClientDpiScaling, HwndBoolFn);
    EnableGdiDpiFn enable_gdi_dpi = (EnableGdiDpiFn)(void *)GetProcAddress(u, MAKEINTRESOURCEA(2709));
    CHECK(enable_gdi_dpi);
    BIND(nt, NtUserEnableChildWindowDpiMessage, EnableChildDpiFn);
    BIND(nt, NtUserIsTouchWindow, IsTouchFn);
    BIND(nt, NtUserShutdownBlockReasonQuery, ShutdownQueryFn);
    BIND(u, CreateSyntheticPointerDevice, CreateSynthPtrFn);
    BIND(imm, ImmGetDefaultIMEWnd, ImmDefaultWndFn);
    BIND(g, CreateCompatibleDC, CreateCompatDcFn);
    BIND(g, CreateCompatibleBitmap, CreateCompatBmpFn);
    BIND(g, CreateRectRgn, CreateRectRgnFn);
    BIND(g, SelectObject, SelectObjFn);
    BIND(g, DeleteObject, DeleteObjFn);
    BIND(g, DeleteDC, DeleteDcFn);

    // 1. Hierarchy, DPI queries, coordinate transforms (with unaligned buffers).
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = disp_watch_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"NtUserBGuestClass";
    CHECK(RegisterClassW(&wc));

    HANDLE old_ctx = SetThreadDpiAwarenessContext((HANDLE)(INT_PTR)-4);
    HWND top = CreateWindowExW(
        0, wc.lpszClassName, L"Top", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        24, 24, 240, 160, NULL, NULL, wc.hInstance, NULL
    );
    HWND child = CreateWindowExW(
        0, L"STATIC", L"C", WS_CHILD | WS_VISIBLE,
        4, 4, 60, 24, top, NULL, wc.hInstance, NULL
    );
    HWND msg_only = CreateWindowExW(
        0, L"STATIC", L"M", WS_POPUP,
        0, 0, 20, 20, HWND_MESSAGE, NULL, wc.hInstance, NULL
    );
    CHECK(top && child && msg_only);

    CHECK(NtUserIsTopLevelWindow(top));
    CHECK(!NtUserIsTopLevelWindow(child));
    CHECK(!NtUserIsTopLevelWindow(GetDesktopWindow()));
    CHECK(!NtUserIsTopLevelWindow(NULL) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // Non-client DPI scaling parity with user32!#2703 & EnableNonClientDpiScaling
    CHECK(NtUserIsNonClientDpiScalingEnabled(top));
    CHECK(!NtUserIsNonClientDpiScalingEnabled(child));
    CHECK(!EnableNonClientDpiScaling(child) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(NtUserIsWindowBroadcastingDpiToChildren(top));
    CHECK(!NtUserIsWindowGDIScaledDpiMessageEnabled(top));

    SetThreadDpiAwarenessContext((HANDLE)(INT_PTR)-3);
    HWND pm1 = CreateWindowExW(
        0, wc.lpszClassName, L"P1", WS_POPUP, 0, 0, 80, 60, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(pm1 && !NtUserIsNonClientDpiScalingEnabled(pm1));
    CHECK(EnableNonClientDpiScaling(pm1) && NtUserIsNonClientDpiScalingEnabled(pm1));

    SetThreadDpiAwarenessContext((HANDLE)(INT_PTR)-1);
    HWND unaware = CreateWindowExW(
        0, wc.lpszClassName, L"U", WS_POPUP, 0, 0, 80, 60, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(unaware);
    CHECK(!NtUserIsNonClientDpiScalingEnabled(unaware));
    CHECK(!NtUserIsWindowBroadcastingDpiToChildren(unaware));
    CHECK(NtUserEnableChildWindowDpiMessage(unaware, TRUE) == 1);
    CHECK(NtUserIsWindowBroadcastingDpiToChildren(unaware));

    SetThreadDpiAwarenessContext((HANDLE)(INT_PTR)-5);
    HWND gdi_wnd = CreateWindowExW(
        0, wc.lpszClassName, L"G", WS_POPUP, 0, 0, 80, 60, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(gdi_wnd && !NtUserIsWindowGDIScaledDpiMessageEnabled(gdi_wnd));
    CHECK(enable_gdi_dpi(gdi_wnd, TRUE) && NtUserIsWindowGDIScaledDpiMessageEnabled(gdi_wnd));
    CHECK(enable_gdi_dpi(gdi_wnd, FALSE) && !NtUserIsWindowGDIScaledDpiMessageEnabled(gdi_wnd));
    SetThreadDpiAwarenessContext(old_ctx);

    CHECK(NtUserInheritWindowMonitor(top, unaware));
    CHECK(NtUserInheritWindowMonitor(top, NULL));
    CHECK(!NtUserInheritWindowMonitor(NULL, top) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    BYTE pt_raw[10];
    memset(pt_raw, 0x5a, sizeof(pt_raw));
    POINT src_pt = {-15, 25};
    memcpy(pt_raw + 1, &src_pt, sizeof(src_pt));
    HANDLE ctx96 = (HANDLE)(INT_PTR)-1;
    HANDLE ctx192 = (HANDLE)(ULONG_PTR)((192u << 8) | 0x11u);
    HANDLE bad_hi_ctx = (HANDLE)(ULONG_PTR)0x1FFFFFFFFULL;
    CHECK(NtUserTransformPoint((POINT *)(pt_raw + 1), ctx96, ctx192, NULL));
    POINT out_pt = {0, 0};
    memcpy(&out_pt, pt_raw + 1, sizeof(out_pt));
    CHECK(out_pt.x == -30 && out_pt.y == 50 && pt_raw[0] == 0x5a && pt_raw[9] == 0x5a);
    CHECK(!NtUserTransformPoint(NULL, ctx96, ctx192, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!NtUserTransformPoint((POINT *)(pt_raw + 1), bad_hi_ctx, ctx192, NULL)
          && GetLastError() == ERROR_INVALID_PARAMETER);

    BYTE rc_raw[18];
    memset(rc_raw, 0x3c, sizeof(rc_raw));
    RECT src_rc = {10, 20, 50, 80};
    memcpy(rc_raw + 1, &src_rc, sizeof(src_rc));
    CHECK(NtUserTransformRect((RECT *)(rc_raw + 1), ctx96, ctx192, NULL));
    RECT out_rc = {0};
    memcpy(&out_rc, rc_raw + 1, sizeof(out_rc));
    CHECK(out_rc.left == 20 && out_rc.top == 40 && out_rc.right == 100 && out_rc.bottom == 160);
    CHECK(rc_raw[0] == 0x3c && rc_raw[17] == 0x3c);
    CHECK(!NtUserTransformRect((RECT *)(rc_raw + 1), ctx96, bad_hi_ctx, NULL)
          && GetLastError() == ERROR_INVALID_PARAMETER);

    // Logical <-> Physical DPI point for window matches #2715/#2716 (arbitrary coords + desktop)
    POINT wpt = {-5000, 9000};
    CHECK(NtUserLogicalToPhysicalDpiPointForWindow(top, &wpt));
    CHECK(NtUserPhysicalToLogicalDpiPointForWindow(top, &wpt));
    CHECK(wpt.x == -5000 && wpt.y == 9000);
    POINT dpt = {120, -60};
    CHECK(NtUserLogicalToPhysicalDpiPointForWindow(GetDesktopWindow(), &dpt));
    CHECK(NtUserPhysicalToLogicalDpiPointForWindow(GetDesktopWindow(), &dpt));

    // 2. Regions (full 32-bit flags), redraws, visibility, switch, child noactivate, SetProp2, suppression.
    HRGN rgn = CreateRectRgn(0, 0, 32, 32);
    CHECK(rgn);
    CHECK(!NtUserSetWindowRgnEx(top, rgn, 2) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!NtUserSetWindowRgnEx(top, rgn, 0x100) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(NtUserSetWindowRgnEx(top, rgn, 1));
    CHECK(NtUserSetWindowRgnEx(top, NULL, 0));

    CHECK(NtUserRedrawFrame(top));
    CHECK(NtUserRedrawFrameAndHook(top));
    CHECK(NtUserRedrawTitle(top, 0x2000));
    CHECK(NtUserUpdateClientRect(top));
    CHECK(NtUserUpdateWindows(top, NULL));

    CHECK(NtUserSetVisible(top, 0) && !IsWindowVisible(top));
    CHECK(NtUserSetVisible(top, 1) && IsWindowVisible(top));
    CHECK(!NtUserSetVisible(top, 0x80) && GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(ShowWindow(top, SW_MINIMIZE) || IsIconic(top));
    CHECK(IsIconic(top));
    CHECK(NtUserSwitchToThisWindow(top, TRUE) && !IsIconic(top));
    CHECK(NtUserSwitchToThisWindow(top, FALSE));
    CHECK(!NtUserSwitchToThisWindow(NULL, TRUE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // SetChildWindowNoActivate parity with user32!#2005
    CHECK(!NtUserSetChildWindowNoActivate(top) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!NtUserSetChildWindowNoActivate(msg_only) && GetLastError() == ERROR_INVALID_PARAMETER);
    LONG child_ex_before = GetWindowLongW(child, GWL_EXSTYLE);
    CHECK(SendMessageW(child, WM_MOUSEACTIVATE, (WPARAM)top, 1) == MA_ACTIVATE);
    CHECK(NtUserSetChildWindowNoActivate(child));
    CHECK(GetWindowLongW(child, GWL_EXSTYLE) == child_ex_before);
    CHECK(SendMessageW(child, WM_MOUSEACTIVATE, (WPARAM)top, 1) == MA_NOACTIVATE);

    WCHAR prop_name[] = L"NtUserBGuestProp";
    BYTE us_raw[18];
    memset(us_raw, 0x71, sizeof(us_raw));
    UnicodeStr64 us = {
        (USHORT)(wcslen(prop_name) * 2),
        (USHORT)((wcslen(prop_name) + 1) * 2),
        0,
        prop_name
    };
    memcpy(us_raw + 1, &us, sizeof(us));
    CHECK(NtUserSetProp2(top, (const UnicodeStr64 *)(us_raw + 1), (HANDLE)(ULONG_PTR)0x4321));
    CHECK(GetPropW(top, prop_name) == (HANDLE)(ULONG_PTR)0x4321);
    CHECK(RemovePropW(top, prop_name) == (HANDLE)(ULONG_PTR)0x4321);

    // Display-change suppression actually blocks WM_DISPLAYCHANGE from ChangeDisplaySettingsW
    CHECK(!NtUserIsWindowDisplayChangeSuppressed(top));
    CHECK(NtUserSuppressWindowDisplayChange(pm1, 1));
    CHECK(NtUserSuppressWindowDisplayChange(unaware, 1));
    CHECK(NtUserSuppressWindowDisplayChange(gdi_wnd, 1));
    InterlockedExchange(&g_disp_changes, 0);
    CHECK(ChangeDisplaySettingsW(NULL, 0) == DISP_CHANGE_SUCCESSFUL);
    CHECK(g_disp_changes == 1);
    CHECK(NtUserSuppressWindowDisplayChange(top, 1));
    CHECK(NtUserIsWindowDisplayChangeSuppressed(top));
    CHECK(ChangeDisplaySettingsW(NULL, 0) == DISP_CHANGE_SUCCESSFUL);
    CHECK(g_disp_changes == 1);
    CHECK(NtUserSuppressWindowDisplayChange(top, 0));
    CHECK(!NtUserIsWindowDisplayChangeSuppressed(top));
    CHECK(ChangeDisplaySettingsW(NULL, 0) == DISP_CHANGE_SUCCESSFUL);
    CHECK(g_disp_changes == 2);

    // 3. Scrollbar (SBDATA populate + SB_CTL consume/null), menu bar, RTL layout, ghost, IME owner.
    SCROLLINFO si = {0};
    si.cbSize = sizeof(si);
    si.fMask = SIF_RANGE | SIF_PAGE | SIF_POS;
    si.nMin = 5;
    si.nMax = 100;
    si.nPage = 10;
    si.nPos = 42;
    SetScrollInfo(top, SB_VERT, &si, FALSE);

    BYTE sb_raw[18];
    memset(sb_raw, 0x99, sizeof(sb_raw));
    BYTE si_raw[30];
    memset(si_raw, 0x66, sizeof(si_raw));
    SCROLLINFO qsi = {0};
    qsi.cbSize = sizeof(qsi);
    qsi.fMask = SIF_ALL;
    memcpy(si_raw + 1, &qsi, sizeof(qsi));
    CHECK(NtUserSBGetParms(top, SB_VERT, sb_raw + 1, si_raw + 1));
    int sb_vals[4] = {0};
    memcpy(sb_vals, sb_raw + 1, sizeof(sb_vals));
    CHECK(sb_vals[0] == 5 && sb_vals[1] == 100 && sb_vals[2] == 10 && sb_vals[3] == 42);
    CHECK(sb_raw[0] == 0x99 && sb_raw[17] == 0x99);
    memcpy(&qsi, si_raw + 1, sizeof(qsi));
    CHECK(qsi.nMin == 5 && qsi.nMax == 100 && qsi.nPos == 42 && si_raw[0] == 0x66 && si_raw[29] == 0x66);
    CHECK(NtUserSBGetParms(top, SB_VERT, NULL, si_raw + 1));

    HWND sb_ctl = CreateWindowExW(
        0, L"SCROLLBAR", L"", WS_CHILD | WS_VISIBLE,
        0, 0, 80, 16, top, NULL, wc.hInstance, NULL
    );
    CHECK(sb_ctl);
    SetScrollInfo(sb_ctl, SB_CTL, &si, FALSE);
    CHECK(NtUserSBGetParms(sb_ctl, SB_CTL, NULL, si_raw + 1));
    memcpy(&qsi, si_raw + 1, sizeof(qsi));
    CHECK(qsi.nPos == 42);
    int ctl_sb[4] = {10, 200, 15, 77};
    memcpy(sb_raw + 1, ctl_sb, sizeof(ctl_sb));
    CHECK(NtUserSBGetParms(sb_ctl, SB_CTL, sb_raw + 1, si_raw + 1));
    memcpy(&qsi, si_raw + 1, sizeof(qsi));
    CHECK(qsi.nMin == 10 && qsi.nMax == 200 && qsi.nPage == 15 && qsi.nPos == 77);
    CHECK(DestroyWindow(sb_ctl));

    HMENU menu = CreateMenu();
    CHECK(menu && AppendMenuW(menu, 0, 201, L"&File") && AppendMenuW(menu, 0, 202, L"&Edit") && SetMenu(top, menu));
    RECT mr0_ltr = {0}, mr1_ltr = {0};
    CHECK(GetMenuItemRect(top, menu, 0, &mr0_ltr) && GetMenuItemRect(top, menu, 1, &mr1_ltr));
    CHECK(mr0_ltr.left < mr1_ltr.left);
    HDC dc = CreateCompatibleDC(NULL);
    HBITMAP bmp = CreateCompatibleBitmap(dc, 120, 40);
    CHECK(dc && bmp);
    HGDIOBJ old_bmp = SelectObject(dc, bmp);
    CHECK(NtUserPaintMenuBar(top, dc, 0, 0, 0, 1) > 0);
    SelectObject(dc, old_bmp);
    DeleteObject(bmp);
    DeleteDC(dc);

    CHECK(NtUserSetMenuFlagRtoL(menu));
    RECT mr0_rtl = {0}, mr1_rtl = {0};
    CHECK(GetMenuItemRect(top, menu, 0, &mr0_rtl) && GetMenuItemRect(top, menu, 1, &mr1_rtl));
    CHECK(mr0_rtl.left > mr1_rtl.left);
    CHECK(!NtUserSetMenuFlagRtoL(NULL) && GetLastError() == 1401);
    CHECK(NtUserSetSysMenu(top));
    CHECK(NtUserSetDialogSystemMenu(top));

    CHECK(NtUserHungWindowFromGhostWindow(unaware) == NULL);
    CHECK(!NtUserGhostWindowFromHungWindow(top));
    CHECK(NtUserRegisterGhostWindow(unaware, top));
    CHECK(NtUserGhostWindowFromHungWindow(top) == unaware);
    CHECK(NtUserHungWindowFromGhostWindow(unaware) == top);

    HWND ime = ImmGetDefaultIMEWnd(top);
    if (ime) {
        CHECK(NtUserSetImeOwnerWindow(ime, top));
        CHECK(GetWindow(ime, GW_OWNER) == top);
        CHECK(NtUserSetImeOwnerWindow(ime, NULL));
    }
    CHECK(!NtUserSetImeOwnerWindow(top, unaware));

    // 4. Input injection, pointer device removal, touch capability, hooks.
    CHECK(NtUserIsMouseInputEnabled());
    VoidBoolFn mouse_enabled = (void *)GetProcAddress(u, MAKEINTRESOURCEA(2520));
    CHECK(mouse_enabled && mouse_enabled());
    SetFocus(top);
    BYTE kbd_raw[26];
    memset(kbd_raw, 0, sizeof(kbd_raw));
    KeybdInput64 ki = { 'B', 0, 0, 0, 0, 0 };
    memcpy(kbd_raw + 1, &ki, sizeof(ki));
    CHECK(NtUserInjectKeyboardInput(kbd_raw + 1, 1));
    ki.dwFlags = KEYEVENTF_KEYUP;
    memcpy(kbd_raw + 1, &ki, sizeof(ki));
    CHECK(NtUserInjectKeyboardInput(kbd_raw + 1, 1));
    MSG kmsg = {0};
    CHECK(NtUserRealInternalGetMessage(&kmsg, top, WM_KEYDOWN, WM_KEYUP, PM_REMOVE, FALSE));
    CHECK(kmsg.message == WM_KEYDOWN && kmsg.wParam == 'B');
    CHECK(NtUserRealInternalGetMessage(&kmsg, top, WM_KEYDOWN, WM_KEYUP, PM_REMOVE, FALSE));
    CHECK(kmsg.message == WM_KEYUP && kmsg.wParam == 'B');

    BYTE mse_raw[34];
    memset(mse_raw, 0, sizeof(mse_raw));
    MouseInput64 mi = { 1, 0, 0, MOUSEEVENTF_MOVE, 0, 0, 0 };
    memcpy(mse_raw + 1, &mi, sizeof(mi));
    CHECK(NtUserInjectMouseInput(mse_raw + 1, 1));

    HANDLE pdev = CreateSyntheticPointerDevice(2, 2, 1);
    CHECK(pdev);
    CHECK(!NtUserInjectPointerInput(pdev, NULL, 1));
    CHECK(NtUserRemoveInjectionDevice(pdev));
    CHECK(!NtUserRemoveInjectionDevice(pdev) && GetLastError() == ERROR_INVALID_HANDLE);

    ULONG tflags = 0;
    CHECK(NtUserModifyWindowTouchCapability(top, 2, TRUE));
    CHECK(NtUserIsTouchWindow(top, &tflags) && tflags == 2);
    CHECK(NtUserModifyWindowTouchCapability(top, 0, FALSE));
    CHECK(!NtUserIsTouchWindow(top, &tflags));

    HHOOK hhk = NtUserSetWindowsHookAW(WH_GETMESSAGE, dummy_hook, FALSE);
    CHECK(hhk && UnhookWindowsHookEx(hhk));

    // 5. Queue wait, yield, zap focus, 3-arg shutdown block, desktop, queue merge, tooltip, console state.
    CHECK(PostMessageW(top, WM_USER + 7, 11, 22));
    CHECK(NtUserWaitAvailableMessageEx(QS_ALLINPUT, 5));
    WaitMsgExFn wait_slot = (void *)GetProcAddress(u, MAKEINTRESOURCEA(2530));
    CHECK(wait_slot && wait_slot(QS_ALLINPUT, 5));
    BYTE msg_raw[sizeof(MSG) + 2];
    memset(msg_raw, 0x44, sizeof(msg_raw));
    // PM_NOREMOVE on is_get_msg=TRUE path must peek without removing
    CHECK(NtUserRealInternalGetMessage((MSG *)(msg_raw + 1), top, WM_USER + 7, WM_USER + 7, PM_NOREMOVE, TRUE));
    MSG got_msg = {0};
    memcpy(&got_msg, msg_raw + 1, sizeof(got_msg));
    CHECK(got_msg.wParam == 11 && got_msg.lParam == 22);
    CHECK(NtUserRealInternalGetMessage((MSG *)(msg_raw + 1), top, WM_USER + 7, WM_USER + 7, PM_REMOVE, TRUE));
    memcpy(&got_msg, msg_raw + 1, sizeof(got_msg));
    CHECK(got_msg.wParam == 11 && got_msg.lParam == 22 && msg_raw[0] == 0x44 && msg_raw[sizeof(MSG) + 1] == 0x44);
    CHECK(!NtUserRealInternalGetMessage(&got_msg, top, WM_USER + 7, WM_USER + 7, PM_REMOVE, FALSE));

    CHECK(!NtUserRealWaitMessageEx(QS_HOTKEY, 1) && GetLastError() == ERROR_TIMEOUT);
    CHECK(!NtUserWaitAvailableMessageEx(QS_HOTKEY, 1) && GetLastError() == ERROR_TIMEOUT);
    CHECK(NtUserYieldTask() == 1);

    SetActiveWindow(top);
    SetFocus(top);
    CHECK(NtUserZapActiveAndFocus());
    CHECK(GetFocus() == NULL && GetActiveWindow() == NULL);

    WCHAR rtxt[4] = { L'B', L'u', L's', L'y' }; // intentionally bounded without NUL
    CHECK(NtUserShutdownBlockReasonCreate(top, rtxt, 4));
    ForeignShutdownCtx fctx = { top, NtUserShutdownReasonDestroy, TRUE, 0 };
    HANDLE th = CreateThread(NULL, 0, foreign_shutdown_worker, &fctx, 0, NULL);
    CHECK(th && WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
    CloseHandle(th);
    CHECK(!fctx.result && fctx.err == ERROR_ACCESS_DENIED);
    WCHAR qbuf[8] = {0};
    DWORD qlen = 8;
    CHECK(NtUserShutdownBlockReasonQuery(top, qbuf, &qlen) && !wcscmp(qbuf, L"Busy"));
    CHECK(NtUserShutdownReasonDestroy(top));

    HDESK hdesk = NtUserOpenThreadDesktop(GetCurrentThreadId(), 0, FALSE, 0);
    CHECK(hdesk && CloseDesktop(hdesk));
    CHECK(!NtUserOpenThreadDesktop(0xffffffffu, 0, FALSE, 0));

    // Queue merge prohibition enforced by AttachThreadInput
    QueueWorkerCtx qctx = {
        CreateEventW(NULL, TRUE, FALSE, NULL),
        CreateEventW(NULL, TRUE, FALSE, NULL),
        0
    };
    CHECK(qctx.ready && qctx.stop);
    HANDLE qth = CreateThread(NULL, 0, queue_merge_worker, &qctx, 0, NULL);
    CHECK(qth && WaitForSingleObject(qctx.ready, 5000) == WAIT_OBJECT_0);
    CHECK(NtUserRegisterSystemThread(1));
    CHECK(!AttachThreadInput(GetCurrentThreadId(), qctx.tid, TRUE) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(NtUserSetThreadQueueMergeSetting(0, 0));
    CHECK(AttachThreadInput(GetCurrentThreadId(), qctx.tid, TRUE));
    CHECK(AttachThreadInput(GetCurrentThreadId(), qctx.tid, FALSE));
    CHECK(!NtUserSetThreadQueueMergeSetting(0, 2) && GetLastError() == ERROR_INVALID_PARAMETER);
    SetEvent(qctx.stop);
    CHECK(WaitForSingleObject(qth, 5000) == WAIT_OBJECT_0);
    CloseHandle(qth);
    CloseHandle(qctx.ready);
    CloseHandle(qctx.stop);

    // Tooltip dismiss posts WM_TOOLTIPDISMISS (0x0345) on solo Ctrl up and auto-unregisters
    CHECK(NtUserRegisterForTooltipDismissNotification(top, 1));
    KeybdInput64 ctrl_down = { VK_CONTROL, 0, 0, 0, 0, 0 };
    KeybdInput64 ctrl_up = { VK_CONTROL, 0, KEYEVENTF_KEYUP, 0, 0, 0 };
    KeybdInput64 a_down = { 'A', 0, 0, 0, 0, 0 };
    KeybdInput64 a_up = { 'A', 0, KEYEVENTF_KEYUP, 0, 0, 0 };
    CHECK(NtUserInjectKeyboardInput(&ctrl_down, 1));
    CHECK(NtUserInjectKeyboardInput(&a_down, 1));
    CHECK(NtUserInjectKeyboardInput(&a_up, 1));
    CHECK(NtUserInjectKeyboardInput(&ctrl_up, 1));
    MSG td_msg = {0};
    CHECK(!PeekMessageW(&td_msg, top, 0x0345, 0x0345, PM_REMOVE));
    CHECK(NtUserInjectKeyboardInput(&ctrl_down, 1));
    CHECK(NtUserInjectKeyboardInput(&ctrl_up, 1));
    CHECK(PeekMessageW(&td_msg, top, 0x0345, 0x0345, PM_REMOVE) && td_msg.message == 0x0345);
    CHECK(NtUserInjectKeyboardInput(&ctrl_down, 1));
    CHECK(NtUserInjectKeyboardInput(&ctrl_up, 1));
    CHECK(!PeekMessageW(&td_msg, top, 0x0345, 0x0345, PM_REMOVE));
    CHECK(NtUserRegisterForTooltipDismissNotification(top, 2));
    CHECK(!NtUserRegisterForTooltipDismissNotification(top, 9) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(NtUserRemoteConnectState() == 0);

    CHECK(!NtUserThreadMessageQueueAttached(0));
    CHECK(!NtUserQuerySendMessage(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    MSG qsend = {0};
    CHECK(!NtUserQuerySendMessage(&qsend));

    // 6. Verify blocked & withheld stubs preserve Wine noncontinuable exception identity.
    CHECK(!verify_blocked_stub(nt, "NtUserInitialize"));
    CHECK(!verify_blocked_stub(nt, "NtUserRemoteConnect"));
    CHECK(!verify_blocked_stub(nt, "NtUserEnableShellWindowManagementBehavior"));
    CHECK(!verify_blocked_stub(nt, "NtUserEnableWindowShellWindowManagementBehavior"));

    CHECK(SetMenu(top, NULL) && DestroyMenu(menu));
    CHECK(DestroyWindow(gdi_wnd) && DestroyWindow(unaware) && DestroyWindow(pm1));
    CHECK(DestroyWindow(msg_only) && DestroyWindow(child) && DestroyWindow(top));
    CHECK(UnregisterClassW(wc.lpszClassName, wc.hInstance));

    puts("PASS ntuser_b");
    return 0;
}
