// Verified Win64 dynamic guest test for win32u DPI syscalls and companion
// user32 private ordinals backed by win32u/dpi63.rs:
// - win32u!NtUserScaleSystemMetricForDPIWithoutCache
// - win32u!NtUserGetActiveProcessesDpis + user32!#2711 (GetActiveProcessesDpis)
// - win32u!NtGdiGetCurrentDpiInfo
// - win32u!NtUserGetCurrentDpiInfoForWindow + user32!#2636 (GetCurrentDpiInfoForWindow)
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

typedef LONG NTSTATUS;
#define NT_STATUS_SUCCESS           ((NTSTATUS)0x00000000L)
#define NT_STATUS_UNSUCCESSFUL      ((NTSTATUS)0xC0000001L)
#define NT_STATUS_ACCESS_VIOLATION  ((NTSTATUS)0xC0000005L)
#define NT_STATUS_INVALID_PARAMETER ((NTSTATUS)0xC000000DL)

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef MONITOR_DEFAULTTOPRIMARY
#define MONITOR_DEFAULTTOPRIMARY 1u
#endif

#define DPI_INFO_SIZE 0x60u
#define DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE ((UINT)-4)

typedef int      (WINAPI *ScaleMetricFn)(UINT, UINT);
typedef DWORD    (WINAPI *ActiveDpisFn)(void);
typedef NTSTATUS (WINAPI *GdiDpiInfoFn)(HMONITOR, void *);
typedef BOOL     (WINAPI *WinDpiInfoFn)(HWND, void *);

typedef ATOM     (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL     (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT  (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef HWND     (WINAPI *GetDesktopWinFn)(void);
typedef int      (WINAPI *GetSysMetricsForDpiFn)(int, UINT);
typedef HMONITOR (WINAPI *MonFromWinFn)(HWND, DWORD);
typedef BOOL     (WINAPI *GetMonInfoWFn)(HMONITOR, LPMONITORINFO);
typedef HANDLE   (WINAPI *SetThreadDpiCtxFn)(HANDLE);
typedef UINT     (WINAPI *GetDpiForWinFn)(HWND);
typedef UINT     (WINAPI *GetDpiForSysFn)(void);
typedef BOOL     (WINAPI *ForceDpiFn)(HWND, UINT);
typedef BOOL     (WINAPI *NtGetDpiForMonFn)(HMONITOR, ULONG, UINT *, UINT *);
typedef LONG     (WINAPI *DisplayConfigSetFn)(const void *);

static DefWinProcWFn g_def_proc = NULL;
static volatile int g_wndproc_calls = 0;

static LRESULT CALLBACK dpi63_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    g_wndproc_calls++;
    return g_def_proc(hwnd, msg, wp, lp);
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static UINT dpi_to_scale(UINT dpi) {
    if (dpi < 48u) dpi = 48u;
    return (UINT)(((uint64_t)dpi * 100u + 48u) / 96u);
}

static DWORD dpi_to_bit(UINT dpi) {
    if (dpi == 0u) return 0u;
    if (dpi < 96u) dpi = 96u;
    if (dpi > 480u) dpi = 480u;
    UINT plateau = ((dpi + 12u) / 24u) * 24u;
    return 1u << ((plateau - 72u) / 24u);
}

static BOOL is_reserved_zero(const unsigned char *buf) {
    size_t i;
    for (i = 0x00; i < 0x08; i++) if (buf[i] != 0) return FALSE;
    for (i = 0x10; i < 0x20; i++) if (buf[i] != 0) return FALSE;
    for (i = 0x30; i < DPI_INFO_SIZE; i++) if (buf[i] != 0) return FALSE;
    return TRUE;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u && u32 && is_port_builtin(w32u) && is_port_builtin(u32));

    // Companion USER32 slots #2636 and #2711 are ordinal-only (-noname).
    CHECK(!GetProcAddress(u32, "GetCurrentDpiInfoForWindow"));
    CHECK(!GetProcAddress(u32, "NtUserGetCurrentDpiInfoForWindow"));
    CHECK(!GetProcAddress(u32, "GetActiveProcessesDpis"));
    CHECK(!GetProcAddress(u32, "NtUserGetActiveProcessesDpis"));

    BIND(w32u, NtUserScaleSystemMetricForDPIWithoutCache, ScaleMetricFn);
    BIND(w32u, NtUserGetActiveProcessesDpis, ActiveDpisFn);
    BIND(w32u, NtGdiGetCurrentDpiInfo, GdiDpiInfoFn);
    BIND(w32u, NtUserGetCurrentDpiInfoForWindow, WinDpiInfoFn);
    BIND_ORD(u32, 2636, GetCurrentDpiInfoForWindow, WinDpiInfoFn);
    BIND_ORD(u32, 2711, GetActiveProcessesDpis, ActiveDpisFn);

    // Standard observers and test controls.
    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, GetDesktopWindow, GetDesktopWinFn);
    BIND(u32, GetSystemMetricsForDpi, GetSysMetricsForDpiFn);
    BIND(u32, MonitorFromWindow, MonFromWinFn);
    BIND(u32, GetMonitorInfoW, GetMonInfoWFn);
    BIND(u32, SetThreadDpiAwarenessContext, SetThreadDpiCtxFn);
    BIND(u32, GetDpiForWindow, GetDpiForWinFn);
    BIND(u32, GetDpiForSystem, GetDpiForSysFn);
    BIND(u32, DisplayConfigSetDeviceInfo, DisplayConfigSetFn);
    BIND(w32u, NtUserForceWindowToDpiForTest, ForceDpiFn);
    BIND(w32u, NtUserGetDpiForMonitor, NtGetDpiForMonFn);
    g_def_proc = DefWindowProcW;

    // ------------------------------------------------------------------
    // 1. NtUserScaleSystemMetricForDPIWithoutCache (30 slots + error paths)
    // ------------------------------------------------------------------
    static const int slot_to_sm[30] = {
        2, 3, 4, 9, 10, 11, 12, 13, 14, 15,
        20, 21, 30, 31, 32, 33, 34, 35, 38, 39,
        49, 50, 51, 52, 53, 54, 55, 71, 72, 92
    };
    static const UINT test_dpis[] = { 48u, 72u, 96u, 100u, 120u, 144u, 150u, 192u, 504u };

    SetLastError(0);
    CHECK(NtUserScaleSystemMetricForDPIWithoutCache(30u, 96u) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(NtUserScaleSystemMetricForDPIWithoutCache(0xFFFFFFFFu, 144u) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(NtUserScaleSystemMetricForDPIWithoutCache(0u, 0u) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(NtUserScaleSystemMetricForDPIWithoutCache(0u, 0x80000000u) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    for (size_t di = 0; di < sizeof(test_dpis) / sizeof(test_dpis[0]); di++) {
        UINT dpi = test_dpis[di];
        for (UINT slot = 0; slot < 30u; slot++) {
            int got = NtUserScaleSystemMetricForDPIWithoutCache(slot, dpi);
            int expected = GetSystemMetricsForDpi(slot_to_sm[slot], dpi);
            CHECK(got == expected);
        }
    }

    int scroll_96 = NtUserScaleSystemMetricForDPIWithoutCache(0u, 96u);
    int scroll_24 = NtUserScaleSystemMetricForDPIWithoutCache(0u, 24u);
    CHECK(scroll_96 > 0 && scroll_24 == (int)(((int64_t)scroll_96 * 24 + 48) / 96));

    // ------------------------------------------------------------------
    // Create live guest windows under PMv2 (-4) and Unaware (-1) contexts
    // ------------------------------------------------------------------
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = dpi63_wndproc;
    wc.hCursor = LoadCursorW(NULL, MAKEINTRESOURCEW(32512));
    CHECK(wc.hCursor);
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroDpi63TestCls";
    CHECK(RegisterClassExW(&wc) != 0);

    HANDLE saved_ctx = SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-4);
    CHECK(saved_ctx != NULL);

    HWND pm2 = CreateWindowExW(
        0, wc.lpszClassName, L"Dpi63PM2", WS_POPUP, 16, 16, 200, 120, NULL, NULL, hinst, NULL);
    CHECK(pm2 != NULL);
    HWND pm2_aux = CreateWindowExW(
        0, wc.lpszClassName, L"Dpi63Aux", WS_POPUP, 32, 32, 160, 100, NULL, NULL, hinst, NULL);
    CHECK(pm2_aux != NULL);
    CHECK(g_wndproc_calls > 0);

    CHECK(SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-1) != NULL);
    HWND unaware = CreateWindowExW(
        0, wc.lpszClassName, L"Dpi63Unaware", WS_POPUP, 24, 24, 160, 100, NULL, NULL, hinst, NULL);
    CHECK(unaware != NULL);
    CHECK(SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-4) != NULL);

    HMONITOR hmon = MonitorFromWindow(pm2, MONITOR_DEFAULTTOPRIMARY);
    CHECK(hmon != NULL);
    MONITORINFO mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = sizeof(mi);
    CHECK(GetMonitorInfoW(hmon, &mi));
    UINT mon_w = (UINT)(mi.rcMonitor.right - mi.rcMonitor.left);
    UINT mon_h = (UINT)(mi.rcMonitor.bottom - mi.rcMonitor.top);
    CHECK(mon_w > 0u && mon_h > 0u);

    UINT mon_dx = 0u, mon_dy = 0u;
    CHECK(NtUserGetDpiForMonitor(hmon, 0u, &mon_dx, &mon_dy));
    CHECK(mon_dx >= 48u && mon_dy >= 48u);

    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));

    // ------------------------------------------------------------------
    // 2. NtGdiGetCurrentDpiInfo (unaligned, NULL HMONITOR, CCD scale, errors)
    // ------------------------------------------------------------------
    unsigned char raw[DPI_INFO_SIZE + 2];
    memset(raw, 0x5a, sizeof(raw));
    CHECK(NtGdiGetCurrentDpiInfo(hmon, raw + 1) == NT_STATUS_SUCCESS);
    CHECK(raw[0] == 0x5a && raw[DPI_INFO_SIZE + 1] == 0x5a);
    {
        const unsigned char *info = raw + 1;
        UINT scale = rd_u32(info, 0x08);
        CHECK(scale == dpi_to_scale(mon_dx));
        CHECK(rd_u32(info, 0x0c) == dpi_to_scale(mon_dx));
        CHECK(rd_u32(info, 0x20) == mon_w);
        CHECK(rd_u32(info, 0x24) == mon_h);
        CHECK(rd_u32(info, 0x28) == mon_dx);
        CHECK(rd_u32(info, 0x2c) == mon_dy);
        // Matches ddraw.dll (0x410e4) and shcore.dll (0x8eefc) scale->DPI formula.
        CHECK((96u * scale + 50u) / 100u == mon_dx);
        CHECK(is_reserved_zero(info));
    }

    // NULL HMONITOR returns primary display DPI info (shcore.dll 0x118cb contract).
    memset(raw, 0x5a, sizeof(raw));
    CHECK(NtGdiGetCurrentDpiInfo(NULL, raw + 1) == NT_STATUS_SUCCESS);
    CHECK(raw[0] == 0x5a && raw[DPI_INFO_SIZE + 1] == 0x5a);
    CHECK(rd_u32(raw + 1, 0x08) == dpi_to_scale(mon_dx));
    CHECK(rd_u32(raw + 1, 0x20) == mon_w && rd_u32(raw + 1, 0x24) == mon_h);

    // CCD SET_SOURCE_DPI_SCALE override updates +0x08 while preserving +0x0c/+0x28/+0x2c.
    {
        uint32_t pkt[6];
        memset(pkt, 0, sizeof(pkt));
        pkt[0] = DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE;
        pkt[1] = (uint32_t)sizeof(pkt);
        pkt[4] = 0u;
        pkt[5] = 1u;
        if (DisplayConfigSetDeviceInfo(pkt) == 0) {
            UINT new_dx = 0u, new_dy = 0u;
            CHECK(NtUserGetDpiForMonitor(hmon, 0u, &new_dx, &new_dy));
            memset(raw, 0x5a, sizeof(raw));
            CHECK(NtGdiGetCurrentDpiInfo(hmon, raw + 1) == NT_STATUS_SUCCESS);
            CHECK(rd_u32(raw + 1, 0x08) == dpi_to_scale(new_dx));
            CHECK(rd_u32(raw + 1, 0x0c) == dpi_to_scale(mon_dx));
            CHECK(rd_u32(raw + 1, 0x28) == mon_dx);
            CHECK(rd_u32(raw + 1, 0x2c) == mon_dy);
            pkt[5] = 0u;
            CHECK(DisplayConfigSetDeviceInfo(pkt) == 0);
        }
    }

    // Error paths matching gdi32!GetCurrentDpiInfo status translation.
    CHECK(NtGdiGetCurrentDpiInfo(hmon, NULL) == NT_STATUS_UNSUCCESSFUL);
    CHECK(NtGdiGetCurrentDpiInfo((HMONITOR)(uintptr_t)0x10009990u, raw + 1)
          == NT_STATUS_INVALID_PARAMETER);
    CHECK(NtGdiGetCurrentDpiInfo(hmon, (void *)(uintptr_t)0x100u) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(NtGdiGetCurrentDpiInfo(hmon, ro_page) == NT_STATUS_ACCESS_VIOLATION);

    // ------------------------------------------------------------------
    // 3. NtUserGetCurrentDpiInfoForWindow & user32!#2636
    // ------------------------------------------------------------------
    HWND desktop = GetDesktopWindow();
    CHECK(desktop != NULL);
    memset(raw, 0x5a, sizeof(raw));
    CHECK(GetCurrentDpiInfoForWindow(desktop, raw + 1));
    CHECK(raw[0] == 0x5a && raw[DPI_INFO_SIZE + 1] == 0x5a);
    CHECK(rd_u32(raw + 1, 0x08) == dpi_to_scale(mon_dx));
    CHECK(rd_u32(raw + 1, 0x20) == mon_w && rd_u32(raw + 1, 0x24) == mon_h);
    CHECK(is_reserved_zero(raw + 1));

    // Unaware window reports 100% effective scale (+0x08) with live monitor geometry.
    memset(raw, 0x5a, sizeof(raw));
    CHECK(NtUserGetCurrentDpiInfoForWindow(unaware, raw + 1));
    CHECK(rd_u32(raw + 1, 0x08) == 100u);
    CHECK(rd_u32(raw + 1, 0x0c) == dpi_to_scale(mon_dx));
    CHECK(rd_u32(raw + 1, 0x20) == mon_w && rd_u32(raw + 1, 0x24) == mon_h);
    CHECK(rd_u32(raw + 1, 0x28) == mon_dx && rd_u32(raw + 1, 0x2c) == mon_dy);

    // Per-window DPI override reflects identically in both win32u and user32!#2636.
    UINT sys_dpi = GetDpiForSystem();
    UINT dpi_a = (sys_dpi == 144u) ? 168u : 144u;
    UINT dpi_b = (sys_dpi == 240u) ? 288u : 240u;
    CHECK(NtUserForceWindowToDpiForTest(pm2, dpi_a));
    CHECK(GetDpiForWindow(pm2) == dpi_a);
    typedef BOOL (WINAPI *LinkFn)(HCURSOR, HCURSOR, UINT);
    typedef BOOL (WINAPI *DisableFn)(void);
    BIND(w32u, NtUserLinkDpiCursor, LinkFn);
    BIND_ORD(u32, 2598, disable_scaling, DisableFn);
    CHECK(!GetProcAddress(u32, "DisableDpiCursorScalingForProcess"));
    HCURSOR linked = LoadCursorW(NULL, MAKEINTRESOURCEW(32513));
    CHECK(linked && linked != wc.hCursor);
    CHECK(NtUserLinkDpiCursor(wc.hCursor, linked, dpi_a));
    CHECK(DefWindowProcW(pm2, WM_SETCURSOR, (WPARAM)pm2, HTCLIENT));
    CHECK(GetCursor() == linked);
    CHECK(disable_scaling());
    CHECK(DefWindowProcW(pm2, WM_SETCURSOR, (WPARAM)pm2, HTCLIENT));
    CHECK(GetCursor() == wc.hCursor);

    memset(raw, 0x5a, sizeof(raw));
    CHECK(NtUserGetCurrentDpiInfoForWindow(pm2, raw + 1));
    CHECK(raw[0] == 0x5a && raw[DPI_INFO_SIZE + 1] == 0x5a);
    CHECK(rd_u32(raw + 1, 0x08) == dpi_to_scale(dpi_a));
    CHECK(rd_u32(raw + 1, 0x0c) == dpi_to_scale(mon_dx));
    CHECK(rd_u32(raw + 1, 0x20) == mon_w && rd_u32(raw + 1, 0x24) == mon_h);
    CHECK(rd_u32(raw + 1, 0x28) == mon_dx && rd_u32(raw + 1, 0x2c) == mon_dy);
    CHECK(is_reserved_zero(raw + 1));

    unsigned char raw2[DPI_INFO_SIZE + 2];
    memset(raw2, 0x5a, sizeof(raw2));
    CHECK(GetCurrentDpiInfoForWindow(pm2, raw2 + 1));
    CHECK(raw2[0] == 0x5a && raw2[DPI_INFO_SIZE + 1] == 0x5a);
    CHECK(memcmp(raw + 1, raw2 + 1, DPI_INFO_SIZE) == 0);

    // Negative window/buffer paths.
    SetLastError(0);
    CHECK(!NtUserGetCurrentDpiInfoForWindow(NULL, raw + 1));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!GetCurrentDpiInfoForWindow((HWND)(uintptr_t)0x00099990u, raw + 1));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!NtUserGetCurrentDpiInfoForWindow(pm2, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!GetCurrentDpiInfoForWindow(pm2, ro_page));
    CHECK(GetLastError() == ERROR_NOACCESS);

    // ------------------------------------------------------------------
    // 4. NtUserGetActiveProcessesDpis & user32!#2711
    // ------------------------------------------------------------------
    CHECK(NtUserForceWindowToDpiForTest(pm2_aux, dpi_b));
    DWORD bit_sys = dpi_to_bit(sys_dpi);
    DWORD bit_a = dpi_to_bit(dpi_a);
    DWORD bit_b = dpi_to_bit(dpi_b);

    SetLastError(0x2468u);
    DWORD dpis_nt = NtUserGetActiveProcessesDpis();
    CHECK(GetLastError() == 0x2468u);
    DWORD dpis_u32 = GetActiveProcessesDpis();
    CHECK(GetLastError() == 0x2468u);
    CHECK(dpis_nt == dpis_u32);
    CHECK((dpis_nt & bit_sys) != 0u);
    CHECK((dpis_nt & bit_a) != 0u);
    CHECK((dpis_nt & bit_b) != 0u);

    // Verify uxtheme.dll (0x171b45ff4) bit-decoding loop finds dpi_a and dpi_b.
    BOOL saw_a = FALSE, saw_b = FALSE;
    DWORD bit_probe = 2u;
    UINT dpi_probe = 96u;
    for (int i = 0; i < 16; i++) {
        if ((dpis_u32 & bit_probe) != 0u) {
            if (dpi_probe == dpi_a) saw_a = TRUE;
            if (dpi_probe == dpi_b) saw_b = TRUE;
        }
        bit_probe <<= 1;
        dpi_probe += 24u;
    }
    CHECK(saw_a && saw_b);

    // Destroying windows removes their forced DPI bits and invalidates HWND queries.
    CHECK(DestroyWindow(pm2_aux));
    DWORD after_one = GetActiveProcessesDpis();
    CHECK((after_one & bit_a) != 0u);
    CHECK((after_one & bit_b) == 0u);

    CHECK(DestroyWindow(pm2));
    CHECK(DestroyWindow(unaware));
    DWORD after_all = NtUserGetActiveProcessesDpis();
    CHECK((after_all & bit_a) == 0u);
    CHECK((after_all & bit_b) == 0u);

    SetLastError(0);
    CHECK(!NtUserGetCurrentDpiInfoForWindow(pm2, raw + 1));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!GetCurrentDpiInfoForWindow(pm2, raw + 1));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(SetThreadDpiAwarenessContext(saved_ctx) != NULL);
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));

    puts("PASS zero_dpi63");
    return 0;
}
