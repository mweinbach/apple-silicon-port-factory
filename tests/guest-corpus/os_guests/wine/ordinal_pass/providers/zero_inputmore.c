// Verified Win64 win32u.dll guest-local input syscall providers (input_more, 8 syscalls):
// - NtUserInitializeInputDeviceInjection
// - NtUserInjectDeviceInput
// - NtUserMarkWindowForRawMouse
// - NtUserShellRegisterHotKey
// - NtUserEnableModernAppWindowKeyboardIntercept
// - NtUserPromotePointer
// - NtUserGetPointerProprietaryId
// - NtUserSetBrokeredForeground
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

typedef LONG NTSTATUS;
#define NT_STATUS_SUCCESS        ((NTSTATUS)0x00000000L)
#define NT_STATUS_INVALID_HANDLE ((NTSTATUS)0xC0000008L)

#ifndef ERROR_NO_DATA
#define ERROR_NO_DATA 232u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef ERROR_HOTKEY_ALREADY_REGISTERED
#define ERROR_HOTKEY_ALREADY_REGISTERED 1409u
#endif
#ifndef ERROR_INVALID_MONITOR_HANDLE
#define ERROR_INVALID_MONITOR_HANDLE 1461u
#endif

#define IM_WM_INPUT        0x00FFu
#define IM_WM_KEYDOWN      0x0100u
#define IM_WM_LBUTTONDOWN  0x0201u
#define IM_WM_POINTERDOWN  0x0246u
#define IM_WM_POINTERUP    0x0247u
#define IM_WM_HOTKEY       0x0312u

#define IM_PT_TOUCH        2u
#define IM_PT_PEN          3u
#define IM_FEEDBACK_INDIR  2u
#define IM_FEEDBACK_NONE   3u

#define IM_RID_INPUT       0x10000003u
#define IM_RIM_TYPEMOUSE   0u
#define IM_RIM_TYPEHID     2u
#define IM_RIDEV_REMOVE    0x00000001u
#define IM_RIDEV_INPUTSINK 0x00000100u

#define IM_MOD_ALT         0x0001
#define IM_MOD_CONTROL     0x0002
#define IM_KEYEVENTF_KEYUP 0x0002u
#define IM_MOUSEEVENTF_MV  0x0001u
#define IM_SM_XVIRT        76
#define IM_SM_YVIRT        77

typedef struct {
    USHORT level;
    USHORT page;
    USHORT usage;
    INT32  logicalMinimum;
    INT32  logicalMaximum;
    USHORT unit;
    USHORT exponent;
    BYTE   count;
    INT32  physicalMinimum;
    INT32  physicalMaximum;
} ImUsageProperties;

typedef struct {
    USHORT page;
    USHORT usage;
    INT32  value;
    USHORT index;
} ImInputInjectionValue;

typedef struct {
    USHORT usUsagePage;
    USHORT usUsage;
    DWORD  dwFlags;
    HWND   hwndTarget;
} ImRawInputDevice;

typedef struct {
    WORD      wVk;
    WORD      wScan;
    DWORD     dwFlags;
    DWORD     time;
    ULONG_PTR dwExtraInfo;
} ImKeybdInput;

typedef struct {
    LONG      dx;
    LONG      dy;
    DWORD     mouseData;
    DWORD     dwFlags;
    DWORD     time;
    ULONG_PTR dwExtraInfo;
} ImMouseInput;

_Static_assert(sizeof(ImUsageProperties) == 32, "USAGE_PROPERTIES size");
_Static_assert(sizeof(ImInputInjectionValue) == 12, "INPUT_INJECTION_VALUE size");
_Static_assert(sizeof(ImRawInputDevice) == 16, "RAWINPUTDEVICE size");
_Static_assert(sizeof(ImKeybdInput) == 24, "KEYBDINPUT size");
_Static_assert(sizeof(ImMouseInput) == 32, "MOUSEINPUT size");

typedef BOOL     (WINAPI *InitDevInjFn)(USHORT, USHORT, const VOID *, ULONG, HMONITOR, ULONG, HANDLE *);
typedef BOOL     (WINAPI *InjDevInFn)(HANDLE, const VOID *, ULONG);
typedef NTSTATUS (WINAPI *MarkRawMouseFn)(HWND);
typedef BOOL     (WINAPI *ShellRegHkFn)(HWND, LONG, LONG, ULONG, HWND);
typedef BOOL     (WINAPI *EnableKbdIntFn)(HWND, BOOL);
typedef BOOL     (WINAPI *PromotePtrFn)(ULONG, ULONG);
typedef BOOL     (WINAPI *GetPtrPropIdFn)(ULONG, VOID *);
typedef BOOL     (WINAPI *SetBrokeredFgFn)(HWND);

typedef BOOL     (WINAPI *RemoveInjDevFn)(HANDLE);
typedef BOOL     (WINAPI *InjKbdFn)(const VOID *, ULONG);
typedef BOOL     (WINAPI *InjMouseFn)(const VOID *, ULONG);

typedef ATOM     (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL     (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT  (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL     (WINAPI *PeekMsgWFn)(MSG *, HWND, UINT, UINT, UINT);
typedef LPARAM   (WINAPI *GetMsgExtraFn)(void);
typedef HWND     (WINAPI *SetFocusFn)(HWND);
typedef HWND     (WINAPI *GetFgWinFn)(void);
typedef BOOL     (WINAPI *SetFgWinFn)(HWND);
typedef BOOL     (WINAPI *LockFgWinFn)(UINT);
typedef BOOL     (WINAPI *UnregHkFn)(HWND, int);
typedef BOOL     (WINAPI *RegRawDevFn)(const ImRawInputDevice *, UINT, UINT);
typedef UINT     (WINAPI *GetRegRawDevFn)(ImRawInputDevice *, PUINT, UINT);
typedef UINT     (WINAPI *GetRawDataFn)(HANDLE, UINT, LPVOID, PUINT, UINT);
typedef HMONITOR (WINAPI *MonFromPtFn)(POINT, DWORD);
typedef int      (WINAPI *GetSysMetFn)(int);
typedef HANDLE   (WINAPI *CreateSynthPtrFn)(UINT32, UINT32, DWORD);
typedef BOOL     (WINAPI *InjectSynthPtrFn)(HANDLE, const VOID *, UINT32);
typedef void     (WINAPI *DestroySynthPtrFn)(HANDLE);

static DefWinProcWFn g_def_proc;

static LRESULT CALLBACK test_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_proc(hwnd, msg, wp, lp);
}

static void drain_msgs(PeekMsgWFn peek, HWND hwnd) {
    MSG m;
    const UINT kinds[] = { IM_WM_INPUT, IM_WM_KEYDOWN, WM_KEYUP, IM_WM_HOTKEY };
    for (unsigned i = 0; i < sizeof(kinds) / sizeof(kinds[0]); ++i)
        while (peek(&m, hwnd, kinds[i], kinds[i], PM_REMOVE)) {}
}

static void write_u32_le(unsigned char *p, uint32_t v) {
    p[0] = (unsigned char)(v & 0xFFu);
    p[1] = (unsigned char)((v >> 8) & 0xFFu);
    p[2] = (unsigned char)((v >> 16) & 0xFFu);
    p[3] = (unsigned char)((v >> 24) & 0xFFu);
}

static uint32_t read_u32_le(const unsigned char *p) {
    return (uint32_t)p[0]
        | ((uint32_t)p[1] << 8)
        | ((uint32_t)p[2] << 16)
        | ((uint32_t)p[3] << 24);
}

static uint64_t read_u64_le(const unsigned char *p) {
    return (uint64_t)read_u32_le(p) | ((uint64_t)read_u32_le(p + 4) << 32);
}

static void build_touch_pti(unsigned char buf[152], uint32_t id, int32_t x, int32_t y, uint32_t flags) {
    memset(buf, 0, 152);
    write_u32_le(buf + 0, IM_PT_TOUCH);
    write_u32_le(buf + 8, IM_PT_TOUCH);
    write_u32_le(buf + 12, id);
    write_u32_le(buf + 20, flags);
    write_u32_le(buf + 40, (uint32_t)x);
    write_u32_le(buf + 44, (uint32_t)y);
    write_u32_le(buf + 108, 7u);
    write_u32_le(buf + 112, (uint32_t)(x - 2));
    write_u32_le(buf + 116, (uint32_t)(y - 2));
    write_u32_le(buf + 120, (uint32_t)(x + 2));
    write_u32_le(buf + 124, (uint32_t)(y + 2));
    write_u32_le(buf + 144, 90u);
    write_u32_le(buf + 148, 512u);
}

static void build_pen_pti(unsigned char buf[152], int32_t x, int32_t y, uint32_t flags) {
    memset(buf, 0, 152);
    write_u32_le(buf + 0, IM_PT_PEN);
    write_u32_le(buf + 8, IM_PT_PEN);
    write_u32_le(buf + 20, flags);
    write_u32_le(buf + 40, (uint32_t)x);
    write_u32_le(buf + 44, (uint32_t)y);
    write_u32_le(buf + 108, 1u);
    write_u32_le(buf + 112, 512u);
}

typedef struct {
    HWND owner;
    EnableKbdIntFn enable_kbd_int;
    BOOL ret;
    DWORD err;
} CrossThreadCtx;

static DWORD WINAPI cross_thread_proc(LPVOID arg) {
    CrossThreadCtx *ctx = (CrossThreadCtx *)arg;
    SetLastError(0);
    ctx->ret = ctx->enable_kbd_int(ctx->owner, TRUE);
    ctx->err = GetLastError();
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32 = LoadLibraryA("user32.dll");
    CHECK(w32u && u32);

    BIND(w32u, NtUserInitializeInputDeviceInjection, InitDevInjFn);
    BIND(w32u, NtUserInjectDeviceInput, InjDevInFn);
    BIND(w32u, NtUserMarkWindowForRawMouse, MarkRawMouseFn);
    BIND(w32u, NtUserShellRegisterHotKey, ShellRegHkFn);
    BIND(w32u, NtUserEnableModernAppWindowKeyboardIntercept, EnableKbdIntFn);
    BIND(w32u, NtUserPromotePointer, PromotePtrFn);
    BIND(w32u, NtUserGetPointerProprietaryId, GetPtrPropIdFn);
    BIND(w32u, NtUserSetBrokeredForeground, SetBrokeredFgFn);
    PromotePtrFn promote = (PromotePtrFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2508));
    SetBrokeredFgFn broker = (SetBrokeredFgFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2522));
    EnableKbdIntFn intercept = (EnableKbdIntFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2584));
    BIND(u32, ShellRegisterHotKey, ShellRegHkFn);
    CHECK(promote && broker && intercept);
    CHECK(!GetProcAddress(u32, "PromotePointer") && !GetProcAddress(u32, "SetBrokeredForeground"));
    CHECK(!GetProcAddress(u32, "EnableModernAppWindowKeyboardIntercept"));
    CHECK(GetProcAddress(u32, MAKEINTRESOURCEA(2671)) == GetProcAddress(u32, "ShellRegisterHotKey"));

    BIND(w32u, NtUserRemoveInjectionDevice, RemoveInjDevFn);
    BIND(w32u, NtUserInjectKeyboardInput, InjKbdFn);
    BIND(w32u, NtUserInjectMouseInput, InjMouseFn);

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, PeekMessageW, PeekMsgWFn);
    BIND(u32, GetMessageExtraInfo, GetMsgExtraFn);
    BIND(u32, SetFocus, SetFocusFn);
    BIND(u32, GetForegroundWindow, GetFgWinFn);
    BIND(u32, SetForegroundWindow, SetFgWinFn);
    BIND(u32, LockSetForegroundWindow, LockFgWinFn);
    BIND(u32, UnregisterHotKey, UnregHkFn);
    BIND(u32, RegisterRawInputDevices, RegRawDevFn);
    BIND(u32, GetRegisteredRawInputDevices, GetRegRawDevFn);
    BIND(u32, GetRawInputData, GetRawDataFn);
    BIND(u32, MonitorFromPoint, MonFromPtFn);
    BIND(u32, GetSystemMetrics, GetSysMetFn);
    BIND(u32, CreateSyntheticPointerDevice, CreateSynthPtrFn);
    BIND(u32, InjectSyntheticPointerInput, InjectSynthPtrFn);
    BIND(u32, DestroySyntheticPointerDevice, DestroySynthPtrFn);
    g_def_proc = DefWindowProcW;

    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = test_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroInputMoreClass";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND w1 = CreateWindowExW(0, wc.lpszClassName, L"W1", WS_POPUP | WS_VISIBLE,
                              20, 20, 260, 200, NULL, NULL, hinst, NULL);
    HWND w2 = CreateWindowExW(0, wc.lpszClassName, L"W2", WS_POPUP | WS_VISIBLE,
                              40, 40, 260, 200, NULL, NULL, hinst, NULL);
    HWND child = CreateWindowExW(0, wc.lpszClassName, L"C1", WS_CHILD | WS_VISIBLE,
                                 0, 0, 80, 60, w1, NULL, hinst, NULL);
    CHECK(w1 && w2 && child);

    // -----------------------------------------------------------------------
    // 1. NtUserSetBrokeredForeground
    // -----------------------------------------------------------------------
    SetLastError(0);
    CHECK(!NtUserSetBrokeredForeground(NULL) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!NtUserSetBrokeredForeground(child) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    CHECK(NtUserSetBrokeredForeground(w1));
    CHECK(GetForegroundWindow() == w1);
    CHECK(LockSetForegroundWindow(1 /* LSFW_LOCK */));
    SetLastError(0);
    CHECK(!SetForegroundWindow(w2) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(broker(w2));
    CHECK(GetForegroundWindow() == w2);

    // -----------------------------------------------------------------------
    // 2. NtUserInitializeInputDeviceInjection + NtUserInjectDeviceInput
    // -----------------------------------------------------------------------
    {
        POINT pt = { 20, 20 };
        HMONITOR hmon = MonitorFromPoint(pt, 1 /* MONITOR_DEFAULTTOPRIMARY */);
        CHECK(hmon != NULL);

        ImUsageProperties prop;
        memset(&prop, 0, sizeof(prop));
        prop.level = 1;
        prop.page = 0x01;
        prop.usage = 0x30;
        prop.logicalMinimum = -100;
        prop.logicalMaximum = 100;
        prop.count = 1;
        prop.physicalMinimum = -100;
        prop.physicalMaximum = 100;

        HANDLE dev = NULL;
        SetLastError(0);
        CHECK(!NtUserInitializeInputDeviceInjection(0, 2, &prop, 1, NULL, IM_FEEDBACK_NONE, &dev)
              && GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(!NtUserInitializeInputDeviceInjection(1, 2, NULL, 1, NULL, IM_FEEDBACK_NONE, &dev)
              && GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(!NtUserInitializeInputDeviceInjection(1, 2, &prop, 1, NULL, IM_FEEDBACK_INDIR, &dev)
              && GetLastError() == ERROR_NOT_SUPPORTED);
        SetLastError(0);
        CHECK(!NtUserInitializeInputDeviceInjection(1, 2, &prop, 1, (HMONITOR)(ULONG_PTR)0xDEAD, IM_FEEDBACK_NONE, &dev)
              && GetLastError() == ERROR_INVALID_MONITOR_HANDLE);

        // Unaligned input USAGE_PROPERTIES + unaligned output HANDLE
        unsigned char raw_prop[40];
        unsigned char raw_dev[16];
        memset(raw_prop, 0, sizeof(raw_prop));
        memset(raw_dev, 0, sizeof(raw_dev));
        memcpy(raw_prop + 1, &prop, sizeof(prop));
        CHECK(NtUserInitializeInputDeviceInjection(
            0x01, 0x02, raw_prop + 1, 1, hmon, IM_FEEDBACK_NONE, (HANDLE *)(raw_dev + 1)));
        memcpy(&dev, raw_dev + 1, sizeof(dev));
        CHECK(dev != NULL);

        ImRawInputDevice rid;
        rid.usUsagePage = 1;
        rid.usUsage = 2;
        rid.dwFlags = IM_RIDEV_INPUTSINK;
        rid.hwndTarget = w1;
        CHECK(RegisterRawInputDevices(&rid, 1, sizeof(rid)));
        drain_msgs(PeekMessageW, w1);

        ImInputInjectionValue bad_usage = { 0x01, 0x31, 5, 0 };
        SetLastError(0);
        CHECK(!NtUserInjectDeviceInput(NULL, &bad_usage, 1) && GetLastError() == ERROR_INVALID_HANDLE);
        SetLastError(0);
        CHECK(!NtUserInjectDeviceInput(dev, &bad_usage, 1) && GetLastError() == ERROR_INVALID_PARAMETER);

        ImInputInjectionValue bad_range = { 0x01, 0x30, 999, 0 };
        SetLastError(0);
        CHECK(!NtUserInjectDeviceInput(dev, &bad_range, 1) && GetLastError() == ERROR_INVALID_PARAMETER);

        ImInputInjectionValue good = { 0x01, 0x30, -42, 3 };
        unsigned char raw_val[20];
        memset(raw_val, 0, sizeof(raw_val));
        memcpy(raw_val + 1, &good, sizeof(good));
        CHECK(NtUserInjectDeviceInput(dev, raw_val + 1, 1));

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(PeekMessageW(&msg, w1, IM_WM_INPUT, IM_WM_INPUT, PM_REMOVE));
        UINT sz = 0;
        CHECK(GetRawInputData((HANDLE)msg.lParam, IM_RID_INPUT, NULL, &sz, 24) == 0);
        CHECK(sz == 24u + 8u + 12u);
        unsigned char pkt[64];
        memset(pkt, 0, sizeof(pkt));
        CHECK(GetRawInputData((HANDLE)msg.lParam, IM_RID_INPUT, pkt, &sz, 24) == sz);
        CHECK(read_u32_le(pkt + 0) == IM_RIM_TYPEHID);
        CHECK(read_u64_le(pkt + 8) == (uint64_t)(uintptr_t)dev);
        CHECK(read_u32_le(pkt + 24) == 12u);
        CHECK(read_u32_le(pkt + 28) == 1u);
        CHECK((int32_t)read_u32_le(pkt + 36) == -42);

        // Tear down via NtUserRemoveInjectionDevice; subsequent inject must fail
        CHECK(NtUserRemoveInjectionDevice(dev));
        SetLastError(0);
        CHECK(!NtUserInjectDeviceInput(dev, raw_val + 1, 1) && GetLastError() == ERROR_INVALID_HANDLE);

        ImRawInputDevice rid_rem = { 1, 2, IM_RIDEV_REMOVE, NULL };
        CHECK(RegisterRawInputDevices(&rid_rem, 1, sizeof(rid_rem)));
    }

    // -----------------------------------------------------------------------
    // 3. NtUserMarkWindowForRawMouse
    // -----------------------------------------------------------------------
    {
        CHECK(NtUserMarkWindowForRawMouse(NULL) == NT_STATUS_INVALID_HANDLE);
        CHECK(NtUserMarkWindowForRawMouse((HWND)(ULONG_PTR)0xDEAD) == NT_STATUS_INVALID_HANDLE);

        CHECK(NtUserSetBrokeredForeground(w1));
        CHECK(NtUserMarkWindowForRawMouse(w1) == NT_STATUS_SUCCESS);

        UINT cnt = 0;
        GetRegisteredRawInputDevices(NULL, &cnt, sizeof(ImRawInputDevice));
        CHECK(cnt >= 1u);
        ImRawInputDevice devs[16];
        UINT cap = cnt < 16u ? cnt : 16u;
        UINT got = GetRegisteredRawInputDevices(devs, &cap, sizeof(ImRawInputDevice));
        CHECK(got >= 1u);
        int matched = 0;
        for (UINT i = 0; i < got; ++i) {
            if (devs[i].usUsagePage == 1 && devs[i].usUsage == 2 && devs[i].hwndTarget == w1) {
                matched = 1;
            }
        }
        CHECK(matched);

        drain_msgs(PeekMessageW, w1);
        ImMouseInput mi;
        memset(&mi, 0, sizeof(mi));
        mi.dx = 13;
        mi.dy = -9;
        mi.dwFlags = IM_MOUSEEVENTF_MV;
        CHECK(NtUserInjectMouseInput(&mi, 1));

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(PeekMessageW(&msg, w1, IM_WM_INPUT, IM_WM_INPUT, PM_REMOVE));
        unsigned char pkt[64];
        UINT sz = sizeof(pkt);
        CHECK(GetRawInputData((HANDLE)msg.lParam, IM_RID_INPUT, pkt, &sz, 24) == 48u);
        CHECK(read_u32_le(pkt + 0) == IM_RIM_TYPEMOUSE);
        CHECK((int32_t)read_u32_le(pkt + 36) == 13);
        CHECK((int32_t)read_u32_le(pkt + 40) == -9);

        ImRawInputDevice rid_rem = { 1, 2, IM_RIDEV_REMOVE, NULL };
        CHECK(RegisterRawInputDevices(&rid_rem, 1, sizeof(rid_rem)));
    }

    // -----------------------------------------------------------------------
    // 4. NtUserShellRegisterHotKey + NtUserEnableModernAppWindowKeyboardIntercept
    // -----------------------------------------------------------------------
    {
        SetLastError(0);
        CHECK(!NtUserShellRegisterHotKey(w1, 1, IM_MOD_CONTROL, 0, w2)
              && GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(!NtUserShellRegisterHotKey(w1, 1, 0x1000, 'K', w2)
              && GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(!NtUserShellRegisterHotKey((HWND)(ULONG_PTR)0xDEAD, 1, IM_MOD_CONTROL, 'K', NULL)
              && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
        SetLastError(0);
        CHECK(!NtUserShellRegisterHotKey(w1, 1, IM_MOD_CONTROL, 'K', (HWND)(ULONG_PTR)0xDEAD)
              && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        SetLastError(0);
        CHECK(!NtUserEnableModernAppWindowKeyboardIntercept(NULL, TRUE)
              && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        // Cross-thread call must fail with ERROR_ACCESS_DENIED
        CrossThreadCtx cctx;
        cctx.owner = w1;
        cctx.enable_kbd_int = NtUserEnableModernAppWindowKeyboardIntercept;
        cctx.ret = TRUE;
        cctx.err = 0;
        HANDLE th = CreateThread(NULL, 0, cross_thread_proc, &cctx, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
        CloseHandle(th);
        CHECK(cctx.ret == FALSE && cctx.err == ERROR_ACCESS_DENIED);

        // Register shell hotkey Ctrl+Alt+F9 routed to w2
        CHECK(NtUserShellRegisterHotKey(w1, 77, IM_MOD_CONTROL | IM_MOD_ALT, 0x78 /* VK_F9 */, w2));
        SetLastError(0);
        CHECK(!NtUserShellRegisterHotKey(w1, 78, IM_MOD_CONTROL | IM_MOD_ALT, 0x78, NULL)
              && GetLastError() == ERROR_HOTKEY_ALREADY_REGISTERED);

        SetFocus(w1);
        drain_msgs(PeekMessageW, w1);
        drain_msgs(PeekMessageW, w2);

        ImKeybdInput k_ctrl_dn = { 0x11, 0, 0, 0, 0 };
        ImKeybdInput k_alt_dn  = { 0x12, 0, 0, 0, 0 };
        ImKeybdInput k_f9_dn   = { 0x78, 0, 0, 0, 0 };
        ImKeybdInput k_f9_up   = { 0x78, 0, IM_KEYEVENTF_KEYUP, 0, 0 };
        ImKeybdInput k_alt_up  = { 0x12, 0, IM_KEYEVENTF_KEYUP, 0, 0 };
        ImKeybdInput k_ctrl_up = { 0x11, 0, IM_KEYEVENTF_KEYUP, 0, 0 };

        CHECK(NtUserInjectKeyboardInput(&k_ctrl_dn, 1));
        CHECK(NtUserInjectKeyboardInput(&k_alt_dn, 1));
        CHECK(NtUserInjectKeyboardInput(&k_f9_dn, 1));
        CHECK(NtUserInjectKeyboardInput(&k_f9_up, 1));

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(PeekMessageW(&msg, w2, IM_WM_HOTKEY, IM_WM_HOTKEY, PM_REMOVE));
        CHECK(msg.wParam == 77u);
        CHECK((uint32_t)msg.lParam == ((uint32_t)(IM_MOD_CONTROL | IM_MOD_ALT) | (0x78u << 16)));

        // Enable modern-app keyboard intercept on focused w1: hotkey bypassed, WM_KEYDOWN delivered to w1
        CHECK(NtUserEnableModernAppWindowKeyboardIntercept(w1, TRUE));
        drain_msgs(PeekMessageW, w1);
        drain_msgs(PeekMessageW, w2);
        CHECK(NtUserInjectKeyboardInput(&k_f9_dn, 1));
        CHECK(NtUserInjectKeyboardInput(&k_f9_up, 1));
        CHECK(!PeekMessageW(&msg, w2, IM_WM_HOTKEY, IM_WM_HOTKEY, PM_REMOVE));
        CHECK(PeekMessageW(&msg, w1, IM_WM_KEYDOWN, IM_WM_KEYDOWN, PM_REMOVE));
        CHECK(msg.wParam == 0x78u);

        // Disable intercept: WM_HOTKEY resumes
        CHECK(intercept(w1, FALSE));
        drain_msgs(PeekMessageW, w1);
        drain_msgs(PeekMessageW, w2);
        CHECK(NtUserInjectKeyboardInput(&k_f9_dn, 1));
        CHECK(NtUserInjectKeyboardInput(&k_f9_up, 1));
        CHECK(PeekMessageW(&msg, w2, IM_WM_HOTKEY, IM_WM_HOTKEY, PM_REMOVE));
        CHECK(msg.wParam == 77u);

        CHECK(NtUserInjectKeyboardInput(&k_alt_up, 1));
        CHECK(NtUserInjectKeyboardInput(&k_ctrl_up, 1));

        // Same-window registration unregisters via standard UnregisterHotKey
        CHECK(ShellRegisterHotKey(w1, 91, IM_MOD_CONTROL, 0x79 /* VK_F10 */, NULL));
        CHECK(UnregisterHotKey(w1, 91));
    }

    // -----------------------------------------------------------------------
    // 5. NtUserPromotePointer + NtUserGetPointerProprietaryId
    // -----------------------------------------------------------------------
    {
        SetLastError(0);
        CHECK(!NtUserPromotePointer(0, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(!NtUserPromotePointer(1, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(!NtUserPromotePointer(65536, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(!NtUserPromotePointer(2, 0x01000000u) && GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(!NtUserPromotePointer(42, 0) && GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(!NtUserGetPointerProprietaryId(2, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
        unsigned char sentinel[16];
        memset(sentinel, 0xA5, sizeof(sentinel));
        SetLastError(0);
        CHECK(!NtUserGetPointerProprietaryId(0, sentinel) && GetLastError() == ERROR_NO_DATA);
        for (int i = 0; i < 16; ++i) CHECK(sentinel[i] == 0xA5);

        HANDLE dev1 = CreateSyntheticPointerDevice(IM_PT_TOUCH, 2, IM_FEEDBACK_NONE);
        HANDLE dev2 = CreateSyntheticPointerDevice(IM_PT_PEN, 1, IM_FEEDBACK_NONE);
        CHECK(dev1 && dev2);

        // Place w2 behind or target w2 (topmost popup at 40..300, 40..240)
        int sx = 120 - GetSystemMetrics(IM_SM_XVIRT);
        int sy = 120 - GetSystemMetrics(IM_SM_YVIRT);
        unsigned char pti[152];
        build_touch_pti(pti, 1, sx, sy, 0x10006u /* DOWN | IN_RANGE | IN_CONTACT */);
        CHECK(InjectSyntheticPointerInput(dev1, pti, 1));

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(PeekMessageW(&msg, NULL, IM_WM_POINTERDOWN, IM_WM_POINTERDOWN, PM_REMOVE));
        uint32_t pid = (uint32_t)(msg.wParam & 0xFFFFu);
        HWND target_w = msg.hwnd;
        CHECK(pid >= 2u && pid <= 65535u);

        // Full 32-bit pointer ID check: high bits must NOT alias low 16 bits
        SetLastError(0);
        CHECK(!NtUserGetPointerProprietaryId(pid | 0x00010000u, sentinel) && GetLastError() == ERROR_NO_DATA);
        for (int i = 0; i < 16; ++i) CHECK(sentinel[i] == 0xA5);

        // Unaligned 16-byte GUID read succeeds deterministically
        unsigned char raw_guid[24];
        memset(raw_guid, 0, sizeof(raw_guid));
        CHECK(NtUserGetPointerProprietaryId(pid, raw_guid + 1));
        unsigned char g1[16], g1_again[16];
        memcpy(g1, raw_guid + 1, 16);
        int nonzero = 0;
        for (int i = 0; i < 16; ++i) if (g1[i] != 0) nonzero = 1;
        CHECK(nonzero);
        GetPtrPropIdFn get_id = (GetPtrPropIdFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2653));
        CHECK(get_id && !GetProcAddress(u32, "GetPointerProprietaryId"));
        CHECK(get_id(pid, g1_again));
        CHECK(memcmp(g1, g1_again, 16) == 0);

        // Promote active pointer contact to synthesized WM_LBUTTONDOWN
        CHECK(promote(pid, 0));
        MSG mmsg;
        memset(&mmsg, 0, sizeof(mmsg));
        CHECK(PeekMessageW(&mmsg, target_w, IM_WM_LBUTTONDOWN, IM_WM_LBUTTONDOWN, PM_REMOVE));
        CHECK(mmsg.hwnd == target_w);
        CHECK((((uintptr_t)GetMessageExtraInfo()) & 0xFFFFFF00u) == 0xFF515700u);

        // Lift touch contact
        build_touch_pti(pti, 1, sx, sy, 0x40000u /* UP */);
        CHECK(InjectSyntheticPointerInput(dev1, pti, 1));
        PeekMessageW(&msg, NULL, IM_WM_POINTERUP, IM_WM_POINTERUP, PM_REMOVE);

        // Second device (pen) yields a distinct proprietary GUID
        build_pen_pti(pti, sx, sy, 0x10006u);
        CHECK(InjectSyntheticPointerInput(dev2, pti, 1));
        CHECK(PeekMessageW(&msg, NULL, IM_WM_POINTERDOWN, IM_WM_POINTERDOWN, PM_REMOVE));
        uint32_t pid2 = (uint32_t)(msg.wParam & 0xFFFFu);
        unsigned char g2[16];
        memset(g2, 0, sizeof(g2));
        CHECK(NtUserGetPointerProprietaryId(pid2, g2));
        CHECK(memcmp(g1, g2, 16) != 0);

        build_pen_pti(pti, sx, sy, 0x40000u);
        CHECK(InjectSyntheticPointerInput(dev2, pti, 1));
        PeekMessageW(&msg, NULL, IM_WM_POINTERUP, IM_WM_POINTERUP, PM_REMOVE);

        DestroySyntheticPointerDevice(dev1);
        DestroySyntheticPointerDevice(dev2);
    }

    CHECK(DestroyWindow(child));
    CHECK(DestroyWindow(w2));
    CHECK(DestroyWindow(w1));
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));

    puts("PASS zero_inputmore");
    return 0;
}
