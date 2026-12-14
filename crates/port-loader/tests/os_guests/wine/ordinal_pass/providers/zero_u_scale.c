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

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif

typedef int      (WINAPI *ToUnicodeExNonDestrFn)(HWND, UINT, UINT, const BYTE *, LPWSTR, int, UINT, HKL);
typedef int      (WINAPI *ToUnicodeExFn)(UINT, UINT, const BYTE *, LPWSTR, int, UINT, HKL);
typedef BOOL     (WINAPI *TransformPointFn)(POINT *, HANDLE, HANDLE);
typedef BOOL     (WINAPI *TransformRectFn)(RECT *, HANDLE, HANDLE);
typedef BOOL     (WINAPI *OwnerMonRectFn)(HWND, HMONITOR, int, RECT *);
typedef BOOL     (WINAPI *HimetricScaleFn)(ULONG_PTR, ULONG_PTR, UINT *, UINT *);
typedef BOOL     (WINAPI *VoidBoolFn)(void);
typedef BOOL     (WINAPI *HwndBoolFn)(HWND);
typedef DWORD    (WINAPI *VoidDwordFn)(void);
typedef UINT     (WINAPI *HwndUintFn)(HWND);
typedef DWORD    (WINAPI *HwndDwordFn)(HWND);
typedef UINT     (WINAPI *VoidUintFn)(void);
typedef SIZE     (WINAPI *VoidSizeFn)(void);
typedef BOOL     (WINAPI *OemBmpSizeFn)(ULONG, SIZE *);
typedef BOOL     (WINAPI *ForceDpiFn)(HWND, UINT);
typedef LRESULT  (WINAPI *EnableChildDpiFn)(HWND, BOOL);

typedef ATOM     (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL     (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT  (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef HWND     (WINAPI *GetDesktopWinFn)(void);
typedef DWORD    (WINAPI *GetWndTidPidFn)(HWND, LPDWORD);
typedef HMONITOR (WINAPI *MonFromWinFn)(HWND, DWORD);
typedef BOOL     (WINAPI *GetMonInfoWFn)(HMONITOR, LPMONITORINFO);
typedef HANDLE   (WINAPI *SetThreadDpiCtxFn)(HANDLE);
typedef BOOL     (WINAPI *SetProcDpiCtxFn)(HANDLE);

static DefWinProcWFn g_def_proc = NULL;

static LRESULT CALLBACK scale_test_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_proc(hwnd, msg, wp, lp);
}

int main(void) {
    HMODULE u32 = LoadLibraryA("user32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    CHECK(u32 && w32u && is_port_builtin(u32) && is_port_builtin(w32u));

    // All 12 target slots are ordinal-only (-noname) in user32.dll.
    CHECK(!GetProcAddress(u32, "ToUnicodeExNonDestructive"));
    CHECK(!GetProcAddress(u32, "TransformPoint"));
    CHECK(!GetProcAddress(u32, "TransformRect"));
    CHECK(!GetProcAddress(u32, "GetOwnerTransformedMonitorRect"));
    CHECK(!GetProcAddress(u32, "NtUserGetOwnerTransformedMonitorRect"));
    CHECK(!GetProcAddress(u32, "GetHimetricScaleFactorFromPixelLocation"));
    CHECK(!GetProcAddress(u32, "IsCurrentProcessGdiScaledX"));
    CHECK(!GetProcAddress(u32, "IsWindowGdiScaledX"));
    CHECK(!GetProcAddress(u32, "GetDialogBaseUnits96"));
    CHECK(!GetProcAddress(u32, "GetWindowDPI"));
    CHECK(!GetProcAddress(u32, "GetRealWindowOwner"));
    CHECK(!GetProcAddress(u32, "GetDpiForSession"));
    CHECK(!GetProcAddress(u32, "GetOemCheckboxSize"));

    BIND_ORD(u32, 2553, ToUnicodeExNonDestructive, ToUnicodeExNonDestrFn);
    BIND_ORD(u32, 2557, TransformPoint, TransformPointFn);
    BIND_ORD(u32, 2558, TransformRect, TransformRectFn);
    BIND_ORD(u32, 2559, GetOwnerTransformedMonitorRect, OwnerMonRectFn);
    BIND_ORD(u32, 2560, GetHimetricScaleFactorFromPixelLocation, HimetricScaleFn);
    BIND_ORD(u32, 2565, IsCurrentProcessGdiScaledX, VoidBoolFn);
    BIND_ORD(u32, 2635, IsWindowGdiScaledX, HwndBoolFn);
    BIND_ORD(u32, 2700, GetDialogBaseUnits96, VoidDwordFn);
    BIND_ORD(u32, 2707, GetWindowDPI, HwndUintFn);
    BIND_ORD(u32, 2712, GetRealWindowOwner, HwndDwordFn);
    BIND_ORD(u32, 2713, GetDpiForSession, VoidUintFn);
    BIND_ORD(u32, 2714, GetOemCheckboxSize, VoidSizeFn);

    // Companion documented user32 / win32u observers and test controls.
    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, GetDesktopWindow, GetDesktopWinFn);
    BIND(u32, GetWindowThreadProcessId, GetWndTidPidFn);
    BIND(u32, MonitorFromWindow, MonFromWinFn);
    BIND(u32, GetMonitorInfoW, GetMonInfoWFn);
    BIND(u32, SetThreadDpiAwarenessContext, SetThreadDpiCtxFn);
    BIND(u32, SetProcessDpiAwarenessContext, SetProcDpiCtxFn);
    BIND(u32, GetDpiForWindow, HwndUintFn);
    BIND(u32, GetDpiForSystem, VoidUintFn);
    BIND(u32, GetDialogBaseUnits, VoidDwordFn);
    BIND(u32, ToUnicodeEx, ToUnicodeExFn);
    BIND_ORD(u32, 2642, ForceWindowToDpiForTest, ForceDpiFn);
    BIND_ORD(u32, 2704, EnableChildWindowDpiMessage, EnableChildDpiFn);
    BIND(w32u, NtUserGetOemBitmapSize, OemBmpSizeFn);
    BIND(w32u, NtUserGetDpiForCurrentProcess, VoidUintFn);

    g_def_proc = DefWindowProcW;
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = scale_test_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroUScaleTestCls";
    CHECK(RegisterClassExW(&wc) != 0);

    // Create windows under distinct DPI awareness contexts.
    HANDLE saved_ctx = SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-4);
    CHECK(saved_ctx != NULL);
    HWND pm2 = CreateWindowExW(
        0, wc.lpszClassName, L"PM2", WS_POPUP, 10, 10, 160, 120, NULL, NULL, hinst, NULL);
    CHECK(pm2 != NULL);
    HWND child = CreateWindowExW(
        0, wc.lpszClassName, L"Child", WS_CHILD, 4, 4, 40, 30, pm2, NULL, hinst, NULL);
    CHECK(child != NULL);

    CHECK(SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-3) != NULL);
    HWND pm1 = CreateWindowExW(
        0, wc.lpszClassName, L"PM1", WS_POPUP, 10, 10, 160, 120, NULL, NULL, hinst, NULL);
    CHECK(pm1 != NULL);

    CHECK(SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-1) != NULL);
    HWND unaware = CreateWindowExW(
        0, wc.lpszClassName, L"Unaware", WS_POPUP, 10, 10, 160, 120, NULL, NULL, hinst, NULL);
    CHECK(unaware != NULL);

    CHECK(SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-2) != NULL);
    HWND sys_win = CreateWindowExW(
        0, wc.lpszClassName, L"SysAware", WS_POPUP, 10, 10, 160, 120, NULL, NULL, hinst, NULL);
    CHECK(sys_win != NULL);

    CHECK(SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-5) != NULL);
    HWND gdi_win = CreateWindowExW(
        0, wc.lpszClassName, L"GdiScaled", WS_POPUP, 10, 10, 160, 120, NULL, NULL, hinst, NULL);
    CHECK(gdi_win != NULL);

    // Thread -5 does not flip process-level GDI scaling (#2565).
    CHECK(!IsCurrentProcessGdiScaledX());
    CHECK(SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-4) != NULL);

    // #2553 ToUnicodeExNonDestructive (8 args, unaligned output buffer).
    BYTE key_state[256];
    memset(key_state, 0, sizeof(key_state));
    key_state[VK_SHIFT] = 0x80;
    WCHAR ref_buf[4] = { 0, 0, 0, 0 };
    int ref_n = ToUnicodeEx('A', 0x1e, key_state, ref_buf, 4, 0x4u, NULL);
    CHECK(ref_n >= 1);

    unsigned char ubuf_raw[16];
    memset(ubuf_raw, 0x5a, sizeof(ubuf_raw));
    WCHAR *ubuf = (WCHAR *)(ubuf_raw + 1);
    SetLastError(0);
    CHECK(ToUnicodeExNonDestructive(NULL, 'A', 0x1e, key_state, ubuf, 4, 0, NULL) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(ToUnicodeExNonDestructive(pm2, 'A', 0x1e, key_state, NULL, 4, 0, NULL) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(ToUnicodeExNonDestructive(pm2, 'A', 0x1e, key_state, ubuf, -1, 0, NULL) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    int got_n = ToUnicodeExNonDestructive(pm2, 'A', 0x1e, key_state, ubuf, 4, 0, NULL);
    CHECK(got_n == ref_n);
    WCHAR ch0 = 0, ch1 = 0xffff;
    memcpy(&ch0, ubuf_raw + 1, sizeof(WCHAR));
    memcpy(&ch1, ubuf_raw + 3, sizeof(WCHAR));
    CHECK(ch0 == ref_buf[0] && ch1 == 0);
    CHECK(ubuf_raw[0] == 0x5a && ubuf_raw[15] == 0x5a);

    // Key-up scan bit clears output[0] and returns 0.
    CHECK(ToUnicodeExNonDestructive(pm2, 'A', 0x801e, key_state, ubuf, 4, 0, NULL) == 0);
    memcpy(&ch0, ubuf_raw + 1, sizeof(WCHAR));
    CHECK(ch0 == 0);

    // #2557 TransformPoint & #2558 TransformRect (3 args, unaligned buffers).
    HANDLE ctx96  = (HANDLE)(uintptr_t)((96u << 8) | 0x11u);
    HANDLE ctx192 = (HANDLE)(uintptr_t)((192u << 8) | 0x11u);
    HANDLE ctx144 = (HANDLE)(uintptr_t)((144u << 8) | 0x11u);
    HANDLE bad_ctx = (HANDLE)(uintptr_t)0x1234u;
    HANDLE bad_dpi = (HANDLE)(uintptr_t)((100u << 8) | 0x11u);
    HANDLE bad_hi  = (HANDLE)(uintptr_t)0x100000022ULL;

    unsigned char pt_raw[12];
    memset(pt_raw, 0x5a, sizeof(pt_raw));
    POINT pt_in = { 100, -40 };
    memcpy(pt_raw + 1, &pt_in, sizeof(POINT));
    CHECK(TransformPoint((POINT *)(pt_raw + 1), ctx96, ctx192));
    POINT pt_out;
    memcpy(&pt_out, pt_raw + 1, sizeof(POINT));
    CHECK(pt_out.x == 200 && pt_out.y == -80);
    CHECK(TransformPoint((POINT *)(pt_raw + 1), ctx192, ctx144));
    memcpy(&pt_out, pt_raw + 1, sizeof(POINT));
    CHECK(pt_out.x == 150 && pt_out.y == -60);
    CHECK(TransformPoint((POINT *)(pt_raw + 1), (HANDLE)(LONG_PTR)-1, (HANDLE)(LONG_PTR)-5));
    memcpy(&pt_out, pt_raw + 1, sizeof(POINT));
    CHECK(pt_out.x == 150 && pt_out.y == -60);
    CHECK(pt_raw[0] == 0x5a && pt_raw[1 + sizeof(POINT)] == 0x5a);

    SetLastError(0);
    CHECK(!TransformPoint(NULL, ctx96, ctx192) && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!TransformPoint((POINT *)(pt_raw + 1), bad_ctx, ctx192)
          && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!TransformPoint((POINT *)(pt_raw + 1), ctx96, bad_dpi)
          && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!TransformPoint((POINT *)(pt_raw + 1), bad_hi, ctx192)
          && GetLastError() == ERROR_INVALID_PARAMETER);

    unsigned char rc_raw[20];
    memset(rc_raw, 0x5a, sizeof(rc_raw));
    RECT rc_in = { 10, -20, 110, 80 };
    memcpy(rc_raw + 1, &rc_in, sizeof(RECT));
    CHECK(TransformRect((RECT *)(rc_raw + 1), ctx96, ctx192));
    RECT rc_out;
    memcpy(&rc_out, rc_raw + 1, sizeof(RECT));
    CHECK(rc_out.left == 20 && rc_out.top == -40 && rc_out.right == 220 && rc_out.bottom == 160);
    CHECK(TransformRect((RECT *)(rc_raw + 1), (HANDLE)(LONG_PTR)-4, (HANDLE)(LONG_PTR)-4));
    CHECK(rc_raw[0] == 0x5a && rc_raw[1 + sizeof(RECT)] == 0x5a);

    SetLastError(0);
    CHECK(!TransformRect(NULL, ctx96, ctx192) && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!TransformRect((RECT *)(rc_raw + 1), ctx96, NULL)
          && GetLastError() == ERROR_INVALID_PARAMETER);

    // #2559 NtUserGetOwnerTransformedMonitorRect (4 args, unaligned output).
    HMONITOR hmon = MonitorFromWindow(pm2, MONITOR_DEFAULTTOPRIMARY);
    CHECK(hmon != NULL);
    MONITORINFO mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = sizeof(mi);
    CHECK(GetMonitorInfoW(hmon, &mi));
    memset(rc_raw, 0x5a, sizeof(rc_raw));
    CHECK(GetOwnerTransformedMonitorRect(pm2, hmon, 0, (RECT *)(rc_raw + 1)));
    memcpy(&rc_out, rc_raw + 1, sizeof(RECT));
    CHECK(memcmp(&rc_out, &mi.rcMonitor, sizeof(RECT)) == 0);
    CHECK(rc_raw[0] == 0x5a && rc_raw[1 + sizeof(RECT)] == 0x5a);
    CHECK(!GetOwnerTransformedMonitorRect(NULL, hmon, 0, (RECT *)(rc_raw + 1)));
    CHECK(!GetOwnerTransformedMonitorRect(pm2, NULL, 0, (RECT *)(rc_raw + 1)));
    CHECK(!GetOwnerTransformedMonitorRect(pm2, hmon, 1, (RECT *)(rc_raw + 1)));
    CHECK(!GetOwnerTransformedMonitorRect(pm2, hmon, 0, NULL));

    // #2560 GetHimetricScaleFactorFromPixelLocation (4 args, PMv2 fast path).
    unsigned char sx_raw[8], sy_raw[8];
    memset(sx_raw, 0x5a, sizeof(sx_raw));
    memset(sy_raw, 0x5a, sizeof(sy_raw));
    UINT init_val = 77u;
    memcpy(sx_raw + 1, &init_val, sizeof(UINT));
    memcpy(sy_raw + 1, &init_val, sizeof(UINT));
    UINT *sx_ptr = (UINT *)(sx_raw + 1);
    UINT *sy_ptr = (UINT *)(sy_raw + 1);

    SetLastError(0);
    CHECK(!GetHimetricScaleFactorFromPixelLocation(0, 0, sx_ptr, sy_ptr)
          && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!GetHimetricScaleFactorFromPixelLocation(1, 0, NULL, sy_ptr)
          && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!GetHimetricScaleFactorFromPixelLocation(1, 0, sx_ptr, NULL)
          && GetLastError() == ERROR_INVALID_PARAMETER);
    UINT got_sx = 0, got_sy = 0;
    memcpy(&got_sx, sx_raw + 1, sizeof(UINT));
    memcpy(&got_sy, sy_raw + 1, sizeof(UINT));
    CHECK(got_sx == 77u && got_sy == 77u);

    CHECK(GetHimetricScaleFactorFromPixelLocation(1, 0, sx_ptr, sy_ptr));
    memcpy(&got_sx, sx_raw + 1, sizeof(UINT));
    memcpy(&got_sy, sy_raw + 1, sizeof(UINT));
    CHECK(got_sx == 1u && got_sy == 1u);
    CHECK(sx_raw[0] == 0x5a && sx_raw[5] == 0x5a && sy_raw[0] == 0x5a && sy_raw[5] == 0x5a);

    // #2635 IsWindowGdiScaledX.
    CHECK(IsWindowGdiScaledX(gdi_win));
    CHECK(!IsWindowGdiScaledX(pm2));
    CHECK(!IsWindowGdiScaledX(pm1));
    CHECK(!IsWindowGdiScaledX(unaware));
    CHECK(!IsWindowGdiScaledX(GetDesktopWindow()));
    SetLastError(0);
    CHECK(!IsWindowGdiScaledX(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);

    // #2700 GetDialogBaseUnits96 & #2713 GetDpiForSession.
    UINT session_dpi = GetDpiForSession();
    CHECK(session_dpi >= 96u);
    CHECK(SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-1) != NULL);
    CHECK(GetDpiForSystem() == 96u);
    CHECK(GetDpiForSession() == session_dpi);
    DWORD units_96_ref = GetDialogBaseUnits();
    DWORD units_96 = GetDialogBaseUnits96();
    CHECK(units_96 == units_96_ref);
    CHECK((units_96 & 0xffffu) > 0u && (units_96 >> 16) > 0u);
    CHECK(SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-4) != NULL);
    CHECK(GetDialogBaseUnits96() == units_96);
    CHECK(GetDpiForSession() == session_dpi);

    // #2707 GetWindowDPI (including PMv1 #2704 opt-in distinction).
    UINT proc_dpi = NtUserGetDpiForCurrentProcess();
    UINT forced_dpi = (proc_dpi == 144u) ? 192u : 144u;
    CHECK(ForceWindowToDpiForTest(pm1, forced_dpi));
    CHECK(ForceWindowToDpiForTest(pm2, forced_dpi));
    CHECK(GetDpiForWindow(pm1) == forced_dpi);
    CHECK(GetWindowDPI(pm1) == proc_dpi);
    CHECK(EnableChildWindowDpiMessage(pm1, TRUE) == 1);
    CHECK(GetWindowDPI(pm1) == forced_dpi);
    CHECK(GetWindowDPI(pm2) == forced_dpi);
    CHECK(GetWindowDPI(unaware) == 96u);
    CHECK(GetWindowDPI(sys_win) == session_dpi);
    CHECK(GetWindowDPI(gdi_win) == 96u);
    CHECK(GetWindowDPI(GetDesktopWindow()) == session_dpi);
    SetLastError(0);
    CHECK(GetWindowDPI(NULL) == 0u && GetLastError() == ERROR_INVALID_PARAMETER);

    // #2712 GetRealWindowOwner (returns owning PID, ERROR_INVALID_WINDOW_HANDLE on bad HWND).
    DWORD self_pid = GetCurrentProcessId();
    DWORD wtp_pid = 0;
    CHECK(GetWindowThreadProcessId(pm2, &wtp_pid) != 0 && wtp_pid == self_pid);
    CHECK(GetRealWindowOwner(pm2) == self_pid);
    CHECK(GetRealWindowOwner(child) == self_pid);
    SetLastError(0);
    CHECK(GetRealWindowOwner(NULL) == 0u && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // #2714 GetOemCheckboxSize (returns 8-byte SIZE by value in RAX).
    SIZE exp_pm2 = { 0, 0 };
    CHECK(NtUserGetOemBitmapSize(0x48u, &exp_pm2));
    SIZE got_pm2 = GetOemCheckboxSize();
    CHECK(got_pm2.cx == exp_pm2.cx && got_pm2.cy == exp_pm2.cy);
    CHECK(got_pm2.cx > 0 && got_pm2.cy > 0);

    CHECK(SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-1) != NULL);
    SIZE exp_96 = { 0, 0 };
    CHECK(NtUserGetOemBitmapSize(0x48u, &exp_96));
    SIZE got_96 = GetOemCheckboxSize();
    CHECK(got_96.cx == exp_96.cx && got_96.cy == exp_96.cy);
    CHECK(got_96.cx > 0 && got_96.cy > 0);
    CHECK(SetThreadDpiAwarenessContext(saved_ctx) != NULL);

    // Post-destroy negative checks.
    CHECK(DestroyWindow(child));
    CHECK(DestroyWindow(pm2));
    CHECK(DestroyWindow(pm1));
    CHECK(DestroyWindow(unaware));
    CHECK(DestroyWindow(sys_win));
    CHECK(DestroyWindow(gdi_win));

    SetLastError(0);
    CHECK(ToUnicodeExNonDestructive(pm2, 'A', 0x1e, key_state, ubuf, 4, 0, NULL) == 0
          && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!IsWindowGdiScaledX(gdi_win) && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(GetWindowDPI(pm2) == 0u && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(GetRealWindowOwner(pm2) == 0u && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!GetOwnerTransformedMonitorRect(pm2, hmon, 0, (RECT *)(rc_raw + 1)));

    // #2565 positive process-level transition (performed last because SetProcessDpiAwarenessContext is write-once).
    CHECK(!IsCurrentProcessGdiScaledX());
    CHECK(SetProcessDpiAwarenessContext((HANDLE)(LONG_PTR)-5));
    CHECK(IsCurrentProcessGdiScaledX());

    CHECK(UnregisterClassW(wc.lpszClassName, hinst));
    puts("PASS zero_u_scale");
    return 0;
}
