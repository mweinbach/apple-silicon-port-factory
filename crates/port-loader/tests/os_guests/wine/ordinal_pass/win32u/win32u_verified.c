// Verified Win64 win32u.dll syscalls and preserved Wine stub exceptions.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define BIND(mod, name, type) type name = (type)(void *)GetProcAddress(mod, #name); CHECK(name)

typedef LONG (WINAPI *DestroyPhysMonFn)(HANDLE);
typedef BOOL (WINAPI *GetPhysMonsFn)(HMONITOR, DWORD, void *);
typedef BOOL (WINAPI *AltTabFn)(HWND, int, void *, void *, UINT, BOOL);
typedef BOOL (WINAPI *IsTouchFn)(HWND, PULONG);
typedef BOOL (WINAPI *RegTouchFn)(HWND, ULONG);
typedef BOOL (WINAPI *UnregTouchFn)(HWND);
typedef BOOL (WINAPI *RegTasklistFn)(HWND);
typedef BOOL (WINAPI *ComboInfoFn)(HWND, void *);
typedef DWORD (WINAPI *ListInfoFn)(HWND);
typedef BOOL (WINAPI *ImpersonateDdeFn)(HWND, HWND);
typedef BOOL (WINAPI *GetGestureCfgFn)(HWND, DWORD, DWORD, PUINT, void *, UINT);
typedef BOOL (WINAPI *SetGestureCfgFn)(HWND, DWORD, UINT, const void *, UINT);
typedef BOOL (WINAPI *GetGestureInfoFn)(HANDLE, void *);
typedef int (WINAPI *GetKbdTypeFn)(int);
typedef BOOL (WINAPI *GetPtrDevPropsFn)(HANDLE, UINT32 *, void *);
typedef BOOL (WINAPI *GetPtrDevsFn)(UINT32 *, void *);
typedef BOOL (WINAPI *GetRawPtrDataFn)(UINT32, UINT32, UINT32, const void *, LONG *);
typedef BOOL (WINAPI *GetTouchInfoFn)(HANDLE, UINT, void *, int);
typedef BOOL (WINAPI *InjectTouchFn)(UINT32, const void *);
typedef BOOL (WINAPI *LockFgFn)(UINT);
typedef BOOL (WINAPI *RegPtrNotifFn)(HWND, BOOL);
typedef BOOL (WINAPI *RegTouchHitFn)(HWND, ULONG);
typedef BOOL (WINAPI *UnloadKbdFn)(HKL);
typedef DWORD (WINAPI *GetGuiResFn)(HANDLE, DWORD);
typedef DWORD (WINAPI *CalcMenuBarFn)(HWND, DWORD, DWORD, DWORD, RECT *);
typedef BOOL (WINAPI *MsgFilterFn)(UINT, DWORD);
typedef BOOL (WINAPI *MsgFilterExFn)(HWND, UINT, DWORD, void *);
typedef BOOL (WINAPI *DrawCaptionFn)(HWND, HDC, const RECT *, UINT);
typedef BOOL (WINAPI *EnableNcDpiFn)(HWND);
typedef BOOL (WINAPI *AutoRotStateFn)(DWORD *);
typedef BOOL (WINAPI *GetAutoRotPrefFn)(DWORD *);
typedef BOOL (WINAPI *SetAutoRotPrefFn)(DWORD);
typedef BOOL (WINAPI *LockWsFn)(void);
typedef BOOL (WINAPI *RegSvcProcFn)(DWORD);
typedef BOOL (WINAPI *SetDblClickFn)(UINT);
typedef BOOL (WINAPI *ShutdownCreateFn)(HWND, LPCWSTR);
typedef BOOL (WINAPI *ShutdownDestroyFn)(HWND);
typedef BOOL (WINAPI *ShutdownQueryFn)(HWND, LPWSTR, DWORD *);
typedef BOOL (WINAPI *SwapMouseFn)(BOOL);
typedef BOOL (WINAPI *GrantAccessFn)(HANDLE, HANDLE, BOOL);
typedef BOOL (WINAPI *ShellHookFn)(HWND);
typedef BOOL (WINAPI *AnimRectsFn)(HWND, int, const RECT *, const RECT *);
typedef BOOL (WINAPI *PointConvFn)(HWND, POINT *);
typedef BOOL (WINAPI *PaintDesktopFn)(HDC);
typedef BOOL (WINAPI *SetWcaFn)(HWND, const void *);
typedef BOOL (WINAPI *SetAffFn)(HWND, DWORD);
typedef BOOL (WINAPI *UpdateWndFn)(HWND);
typedef HWND (WINAPI *WndFromPhysPtFn)(POINT);
typedef HANDLE (WINAPI *SetThreadDpiCtxFn)(HANDLE);
typedef HWND (WINAPI *GetTaskmanFn)(void);
typedef HWND (WINAPI *SetTaskmanFn)(HWND);
typedef HDC (WINAPI *CreateCompatDcFn)(HDC);
typedef HBITMAP (WINAPI *CreateCompatBmpFn)(HDC, int, int);
typedef HGDIOBJ (WINAPI *SelectObjFn)(HDC, HGDIOBJ);
typedef BOOL (WINAPI *DeleteObjFn)(HGDIOBJ);
typedef BOOL (WINAPI *DeleteDcFn)(HDC);

typedef struct {
    HANDLE hPhysicalMonitor;
    WCHAR szPhysicalMonitorDescription[128];
} PhysMon;
typedef struct {
    DWORD attr;
    const void *data;
    DWORD size;
} WcaData;
typedef struct {
    DWORD cbSize;
    RECT rcItem;
    RECT rcButton;
    DWORD stateButton;
    HWND hwndCombo;
    HWND hwndItem;
    HWND hwndList;
} ComboInfo64;
_Static_assert(sizeof(PhysMon) == 264, "Win64 PHYSICAL_MONITOR");
_Static_assert(sizeof(WcaData) == 24, "Win64 WINDOWCOMPOSITIONATTRIBUTEDATA");
_Static_assert(sizeof(ComboInfo64) == 64, "Win64 COMBOBOXINFO");

static int (*c_handler)(EXCEPTION_RECORD *, void *, CONTEXT *, DISPATCHER_CONTEXT *);
static volatile unsigned seen;
static volatile ULONG_PTR module_arg, target_arg;
static volatile DWORD exc_code, exc_flags, exc_count;
static FARPROC selected_stub;
extern int invoke_win32u_stub(void);
__asm__(".text\n.p2align 4\n.globl invoke_win32u_stub\n.seh_proc invoke_win32u_stub\n"
        "invoke_win32u_stub:\n subq $40,%rsp\n.seh_stackalloc 40\n"
        ".seh_handler inspect_win32u_stub,@except,@unwind\n.seh_endprologue\n"
        "w32u_stub_begin:\n callq *selected_stub(%rip)\n nop\n"
        "w32u_stub_end:\n xorl %eax,%eax\n jmp w32u_stub_ret\n"
        "w32u_stub_caught:\n movl $1,%eax\n"
        "w32u_stub_ret:\n addq $40,%rsp\n retq\n"
        ".seh_handlerdata\n.long 1\n.rva w32u_stub_begin,w32u_stub_end\n.long 1\n.rva w32u_stub_caught\n"
        ".text\n.seh_endproc\n");

__attribute__((used, noinline)) int inspect_win32u_stub(
    EXCEPTION_RECORD *rec, void *frame, CONTEXT *ctx, DISPATCHER_CONTEXT *dc
) {
    if (!(rec->ExceptionFlags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND))) {
        ++seen;
        exc_code = rec->ExceptionCode;
        exc_flags = rec->ExceptionFlags;
        exc_count = rec->NumberParameters;
        module_arg = rec->ExceptionInformation[0];
        target_arg = rec->ExceptionInformation[1];
    }
    return c_handler(rec, frame, ctx, dc);
}

static int probe_rejected_stub(HMODULE nt, const char *name) {
    unsigned before = seen;
    selected_stub = GetProcAddress(nt, name);
    CHECK(selected_stub && invoke_win32u_stub() == 1);
    CHECK(seen == before + 1);
    CHECK(exc_code == 0x80000100u && exc_flags == EXCEPTION_NONCONTINUABLE && exc_count == 2);
    CHECK(!IS_INTRESOURCE(module_arg) && !strcmp((const char *)module_arg, "win32u"));
    CHECK(!IS_INTRESOURCE(target_arg) && !strcmp((const char *)target_arg, name));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"win32u.dll");
    HMODULE u = LoadLibraryW(L"user32.dll");
    HMODULE g = LoadLibraryW(L"gdi32.dll");
    HMODULE dx = LoadLibraryW(L"dxva2.dll");
    HMODULE vc = LoadLibraryW(L"vcruntime140.dll");
    CHECK(nt && u && g && dx && vc);
    c_handler = (void *)GetProcAddress(vc, "__C_specific_handler");
    CHECK(c_handler);

    // Bind all 45 verified win32u exports.
    BIND(nt, NtGdiDestroyPhysicalMonitor, DestroyPhysMonFn);
    BIND(nt, NtUserGetAltTabInfo, AltTabFn);
    BIND(nt, NtUserIsTouchWindow, IsTouchFn);
    BIND(nt, NtUserRegisterTasklist, RegTasklistFn);
    BIND(nt, NtUserGetComboBoxInfo, ComboInfoFn);
    BIND(nt, NtUserGetListBoxInfo, ListInfoFn);
    BIND(nt, NtUserImpersonateDdeClientWindow, ImpersonateDdeFn);
    BIND(nt, NtUserGetGestureConfig, GetGestureCfgFn);
    BIND(nt, NtUserGetGestureInfo, GetGestureInfoFn);
    BIND(nt, NtUserGetKeyboardType, GetKbdTypeFn);
    BIND(nt, NtUserGetPointerDeviceProperties, GetPtrDevPropsFn);
    BIND(nt, NtUserGetPointerDevices, GetPtrDevsFn);
    BIND(nt, NtUserGetRawPointerDeviceData, GetRawPtrDataFn);
    BIND(nt, NtUserGetTouchInputInfo, GetTouchInfoFn);
    BIND(nt, NtUserInjectTouchInput, InjectTouchFn);
    BIND(nt, NtUserLockSetForegroundWindow, LockFgFn);
    BIND(nt, NtUserRegisterPointerDeviceNotifications, RegPtrNotifFn);
    BIND(nt, NtUserRegisterTouchHitTestingWindow, RegTouchHitFn);
    BIND(nt, NtUserSetGestureConfig, SetGestureCfgFn);
    BIND(nt, NtUserUnloadKeyboardLayout, UnloadKbdFn);
    BIND(nt, NtUserGetGuiResources, GetGuiResFn);
    BIND(nt, NtUserCalcMenuBar, CalcMenuBarFn);
    BIND(nt, NtUserChangeWindowMessageFilter, MsgFilterFn);
    BIND(nt, NtUserChangeWindowMessageFilterEx, MsgFilterExFn);
    BIND(nt, NtUserDrawCaption, DrawCaptionFn);
    BIND(nt, NtUserEnableNonClientDpiScaling, EnableNcDpiFn);
    BIND(nt, NtUserGetAutoRotationState, AutoRotStateFn);
    BIND(nt, NtUserGetDisplayAutoRotationPreferences, GetAutoRotPrefFn);
    BIND(nt, NtUserLockWorkStation, LockWsFn);
    BIND(nt, NtUserRegisterServicesProcess, RegSvcProcFn);
    BIND(nt, NtUserSetDisplayAutoRotationPreferences, SetAutoRotPrefFn);
    BIND(nt, NtUserSetDoubleClickTime, SetDblClickFn);
    BIND(nt, NtUserShutdownBlockReasonQuery, ShutdownQueryFn);
    BIND(nt, NtUserSwapMouseButton, SwapMouseFn);
    BIND(nt, NtUserUserHandleGrantAccess, GrantAccessFn);
    BIND(nt, NtUserDeregisterShellHookWindow, ShellHookFn);
    BIND(nt, NtUserDrawAnimatedRects, AnimRectsFn);
    BIND(nt, NtUserLogicalToPhysicalPoint, PointConvFn);
    BIND(nt, NtUserPaintDesktop, PaintDesktopFn);
    BIND(nt, NtUserPhysicalToLogicalPoint, PointConvFn);
    BIND(nt, NtUserRegisterShellHookWindow, ShellHookFn);
    BIND(nt, NtUserSetWindowCompositionAttribute, SetWcaFn);
    BIND(nt, NtUserSetWindowDisplayAffinity, SetAffFn);
    BIND(nt, NtUserUpdateWindow, UpdateWndFn);
    BIND(nt, NtUserWindowFromPhysicalPoint, WndFromPhysPtFn);

    // Helper bindings from user32 / gdi32 / dxva2.
    BIND(dx, GetPhysicalMonitorsFromHMONITOR, GetPhysMonsFn);
    BIND(u, RegisterTouchWindow, RegTouchFn);
    BIND(u, UnregisterTouchWindow, UnregTouchFn);
    BIND(u, ShutdownBlockReasonCreate, ShutdownCreateFn);
    BIND(u, ShutdownBlockReasonDestroy, ShutdownDestroyFn);
    BIND(u, SetThreadDpiAwarenessContext, SetThreadDpiCtxFn);
    BIND(u, GetTaskmanWindow, GetTaskmanFn);
    BIND(u, SetTaskmanWindow, SetTaskmanFn);
    BIND(g, CreateCompatibleDC, CreateCompatDcFn);
    BIND(g, CreateCompatibleBitmap, CreateCompatBmpFn);
    BIND(g, SelectObject, SelectObjFn);
    BIND(g, DeleteObject, DeleteObjFn);
    BIND(g, DeleteDC, DeleteDcFn);

    // 1. NtGdiDestroyPhysicalMonitor returns NTSTATUS and preserves LastError.
    SetLastError(0x1357);
    CHECK(NtGdiDestroyPhysicalMonitor(NULL) == (LONG)0xc0000008u);
    CHECK(GetLastError() == 0x1357);
    HMONITOR hmon = MonitorFromPoint((POINT){0, 0}, MONITOR_DEFAULTTOPRIMARY);
    CHECK(hmon);
    PhysMon pm = {0};
    CHECK(GetPhysicalMonitorsFromHMONITOR(hmon, 1, &pm) && pm.hPhysicalMonitor);
    SetLastError(0x2468);
    CHECK(NtGdiDestroyPhysicalMonitor(pm.hPhysicalMonitor) == 0);
    CHECK(GetLastError() == 0x2468);
    CHECK(NtGdiDestroyPhysicalMonitor(pm.hPhysicalMonitor) == (LONG)0xc0000008u);
    CHECK(GetLastError() == 0x2468);

    // Create a top-level guest window plus combo/listbox children.
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"Win32uVerifiedGuestClass";
    CHECK(RegisterClassW(&wc));
    HWND hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"Verified", WS_POPUP | WS_CAPTION,
        20, 20, 240, 160, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(hwnd);

    // 2. NtUserIsTouchWindow preserves caller sentinel on FALSE (unaligned).
    BYTE touch_raw[6];
    memset(touch_raw, 0xa5, sizeof(touch_raw));
    DWORD sentinel = 0xdeadbeefu;
    memcpy(touch_raw + 1, &sentinel, 4);
    CHECK(!NtUserIsTouchWindow(hwnd, (PULONG)(touch_raw + 1)));
    DWORD got = 0;
    memcpy(&got, touch_raw + 1, 4);
    CHECK(got == 0xdeadbeefu);
    CHECK(RegisterTouchWindow(hwnd, 2));
    CHECK(NtUserIsTouchWindow(hwnd, (PULONG)(touch_raw + 1)));
    memcpy(&got, touch_raw + 1, 4);
    CHECK(got == 2 && touch_raw[0] == 0xa5 && touch_raw[5] == 0xa5);
    CHECK(UnregisterTouchWindow(hwnd));
    sentinel = 0x11223344u;
    memcpy(touch_raw + 1, &sentinel, 4);
    CHECK(!NtUserIsTouchWindow(hwnd, (PULONG)(touch_raw + 1)));
    memcpy(&got, touch_raw + 1, 4);
    CHECK(got == 0x11223344u);

    // 3. NtUserRegisterTasklist rejects 64-bit truncated HWNDs; registers valid top-level.
    HWND prev_taskman = GetTaskmanWindow();
    CHECK(!NtUserRegisterTasklist(NULL) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    HWND bad_hi = (HWND)((1ULL << 32) | (ULONG_PTR)hwnd);
    CHECK(!NtUserRegisterTasklist(bad_hi) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(NtUserRegisterTasklist(hwnd) && GetTaskmanWindow() == hwnd);
    SetTaskmanWindow(prev_taskman);

    // 4. NtUserGetAltTabInfo 6-arg ABI.
    BYTE ati[40] = {0};
    DWORD ati_sz = sizeof(ati);
    memcpy(ati, &ati_sz, 4);
    BYTE label_buf[16] = {0};
    CHECK(!NtUserGetAltTabInfo(NULL, 0, ati, label_buf, 8, FALSE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!NtUserGetAltTabInfo(hwnd, -1, ati, label_buf, 8, TRUE));
    CHECK(!NtUserGetAltTabInfo(hwnd, -1, ati, label_buf, 8, FALSE));

    // 5. Menu bar, shell hooks, UIPI filters, double-click, mouse swap, keyboard type.
    HMENU menu = CreateMenu();
    CHECK(menu && AppendMenuW(menu, 0, 101, L"&File") && SetMenu(hwnd, menu));
    BYTE rect_raw[18];
    memset(rect_raw, 0x55, sizeof(rect_raw));
    CHECK(NtUserCalcMenuBar(hwnd, 0, 200, 0, (RECT *)(rect_raw + 1)) > 0);
    CHECK(rect_raw[0] == 0x55 && rect_raw[17] == 0x55);

    CHECK(NtUserRegisterShellHookWindow(hwnd));
    CHECK(NtUserDeregisterShellHookWindow(hwnd));
    CHECK(!NtUserDeregisterShellHookWindow(hwnd));

    CHECK(NtUserChangeWindowMessageFilter(0x0401, 1));
    BYTE cfs_raw[10];
    memset(cfs_raw, 0x44, sizeof(cfs_raw));
    DWORD cfs_sz = 8;
    memcpy(cfs_raw + 1, &cfs_sz, 4);
    CHECK(NtUserChangeWindowMessageFilterEx(hwnd, 0x0401, 2, cfs_raw + 1));
    DWORD ext_status = 0;
    memcpy(&ext_status, cfs_raw + 5, 4);
    CHECK(ext_status == 3 && cfs_raw[0] == 0x44 && cfs_raw[9] == 0x44);
    CHECK(NtUserChangeWindowMessageFilter(0x0401, 2));

    UINT old_dc = GetDoubleClickTime();
    CHECK(NtUserSetDoubleClickTime(321) && GetDoubleClickTime() == 321);
    CHECK(NtUserSetDoubleClickTime(old_dc));
    BOOL was_swapped = NtUserSwapMouseButton(TRUE);
    CHECK(NtUserSwapMouseButton(was_swapped));
    CHECK(NtUserGetKeyboardType(0) == 4 || NtUserGetKeyboardType(0) == 7);
    CHECK(NtUserGetKeyboardType(2) == 12 && NtUserGetKeyboardType(-1) == 0);

    // 6. Auto-rotation, shutdown query, display affinity, WCA, points, DPI scaling.
    BYTE rot_raw[6];
    memset(rot_raw, 0x77, sizeof(rot_raw));
    CHECK(NtUserGetAutoRotationState((DWORD *)(rot_raw + 1)));
    DWORD rot = 0;
    memcpy(&rot, rot_raw + 1, 4);
    CHECK((rot & 0x20u) != 0);
    CHECK(NtUserGetDisplayAutoRotationPreferences((DWORD *)(rot_raw + 1)));
    DWORD old_pref = 0;
    memcpy(&old_pref, rot_raw + 1, 4);
    CHECK(!NtUserSetDisplayAutoRotationPreferences(0x100));
    CHECK(NtUserSetDisplayAutoRotationPreferences(0x3));
    CHECK(NtUserGetDisplayAutoRotationPreferences((DWORD *)(rot_raw + 1)));
    memcpy(&rot, rot_raw + 1, 4);
    CHECK(rot == 0x3 && rot_raw[0] == 0x77 && rot_raw[5] == 0x77);
    CHECK(NtUserSetDisplayAutoRotationPreferences(old_pref));

    CHECK(ShutdownBlockReasonCreate(hwnd, L"Busy"));
    DWORD rlen = 0;
    CHECK(NtUserShutdownBlockReasonQuery(hwnd, NULL, &rlen) && rlen == 5);
    WCHAR rbuf[8] = {0};
    CHECK(NtUserShutdownBlockReasonQuery(hwnd, rbuf, &rlen) && !wcscmp(rbuf, L"Busy"));
    CHECK(ShutdownBlockReasonDestroy(hwnd));

    CHECK(NtUserSetWindowDisplayAffinity(hwnd, 0));
    CHECK(!NtUserSetWindowDisplayAffinity(hwnd, 1) && GetLastError() == ERROR_NOT_SUPPORTED);
    DWORD dark = 1;
    WcaData wca = {26, &dark, sizeof(dark)};
    CHECK(NtUserSetWindowCompositionAttribute(hwnd, &wca));
    WcaData bad_wca = {19, &dark, sizeof(dark)};
    CHECK(!NtUserSetWindowCompositionAttribute(hwnd, &bad_wca) && GetLastError() == ERROR_NOT_SUPPORTED);

    POINT pt = {12, 34};
    CHECK(NtUserLogicalToPhysicalPoint(hwnd, &pt) && pt.x == 12 && pt.y == 34);
    CHECK(NtUserPhysicalToLogicalPoint(hwnd, &pt) && pt.x == 12 && pt.y == 34);
    (void)NtUserWindowFromPhysicalPoint((POINT){0, 0});

    HANDLE old_dpi_ctx = SetThreadDpiAwarenessContext((HANDLE)(INT_PTR)-3);
    HWND dpi_hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"", WS_POPUP, 0, 0, 64, 64, NULL, NULL, wc.hInstance, NULL
    );
    CHECK(dpi_hwnd && NtUserEnableNonClientDpiScaling(dpi_hwnd));
    CHECK(DestroyWindow(dpi_hwnd));
    SetThreadDpiAwarenessContext(old_dpi_ctx);

    // 7. PaintDesktop, DrawCaption, UpdateWindow, DrawAnimatedRects.
    HDC dc = CreateCompatibleDC(NULL);
    HBITMAP bmp = CreateCompatibleBitmap(dc, 32, 24);
    CHECK(dc && bmp);
    HGDIOBJ old_bmp = SelectObject(dc, bmp);
    RECT cap_rc = {0, 0, 32, 20};
    CHECK(NtUserPaintDesktop(dc));
    CHECK(NtUserDrawCaption(hwnd, dc, &cap_rc, 0x09));
    CHECK(NtUserUpdateWindow(hwnd));
    CHECK(!NtUserDrawAnimatedRects(hwnd, 99, &cap_rc, &cap_rc));
    SelectObject(dc, old_bmp);
    DeleteObject(bmp);
    DeleteDC(dc);

    // 8. GUI resources and job user-handle grant.
    CHECK(NtUserGetGuiResources(GetCurrentProcess(), 1) > 0);
    HANDLE job = CreateJobObjectW(NULL, NULL);
    CHECK(job);
    DWORD ui_mask = 1;
    CHECK(SetInformationJobObject(job, 4, &ui_mask, sizeof(ui_mask)));
    CHECK(NtUserUserHandleGrantAccess((HANDLE)menu, job, TRUE));
    CHECK(NtUserUserHandleGrantAccess((HANDLE)menu, job, FALSE));
    CHECK(CloseHandle(job));

    // 9. Controls (COMBOBOX / LISTBOX), gesture/touch/pointer, DDE/session checks.
    HWND combo = CreateWindowExW(0, L"COMBOBOX", NULL, WS_CHILD | 0x0002, 4, 4, 80, 60, hwnd, NULL, wc.hInstance, NULL);
    HWND lbox = CreateWindowExW(0, L"LISTBOX", NULL, WS_CHILD, 4, 70, 80, 60, hwnd, NULL, wc.hInstance, NULL);
    CHECK(combo && lbox);
    ComboInfo64 cbi = {0};
    cbi.cbSize = sizeof(cbi);
    CHECK(NtUserGetComboBoxInfo(combo, &cbi) && cbi.hwndCombo == combo);
    (void)NtUserGetListBoxInfo(lbox);
    CHECK(!NtUserGetListBoxInfo(NULL));
    CHECK(DestroyWindow(combo) && DestroyWindow(lbox));

    DWORD set_cfg[3] = {3, 1, 0};
    DWORD get_cfg[3] = {3, 0, 0};
    UINT cfg_n = 1;
    CHECK(NtUserSetGestureConfig(hwnd, 0, 1, set_cfg, 12));
    CHECK(NtUserGetGestureConfig(hwnd, 0, 0, &cfg_n, get_cfg, 12) && cfg_n == 1 && get_cfg[1] == 1);
    CHECK(NtUserRegisterTouchHitTestingWindow(hwnd, 1));
    CHECK(NtUserRegisterPointerDeviceNotifications(hwnd, TRUE));
    UINT32 dev_n = 0;
    CHECK(NtUserGetPointerDevices(&dev_n, NULL));
    CHECK(!NtUserGetPointerDeviceProperties(NULL, &dev_n, NULL));
    CHECK(!NtUserGetRawPointerDeviceData(0, 0, 0, NULL, NULL));
    CHECK(!NtUserGetGestureInfo(NULL, NULL));
    CHECK(!NtUserGetTouchInputInfo(NULL, 0, NULL, 0));
    CHECK(!NtUserInjectTouchInput(0, NULL));
    CHECK(!NtUserImpersonateDdeClientWindow(hwnd, hwnd));
    CHECK(!NtUserUnloadKeyboardLayout(NULL));
    CHECK(!NtUserLockSetForegroundWindow(99));
    (void)NtUserLockWorkStation();
    CHECK(!NtUserRegisterServicesProcess(0));

    CHECK(SetMenu(hwnd, NULL) && DestroyMenu(menu));
    CHECK(DestroyWindow(hwnd) && UnregisterClassW(wc.lpszClassName, wc.hInstance));

    // 10. Verify rejected candidates preserve Wine stub exception identity.
    CHECK(!probe_rejected_stub(nt, "NtUserInitialize"));
    CHECK(!probe_rejected_stub(nt, "NtGdiEnumObjects"));
    CHECK(!probe_rejected_stub(nt, "NtUserAllowSetForegroundWindow"));
    CHECK(!probe_rejected_stub(nt, "NtUserShutdownBlockReasonCreate"));

    puts("PASS win32u_verified");
    return 0;
}
