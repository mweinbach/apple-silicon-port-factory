// Dynamic Win64 guest probe for SHCore #225 (CanOverrideScaleFactor),
// #226 (GetScalingOverride), and their SystemParametersInfoW/A scaling-override
// backing (0x009E, 0x009F, 0x00A5, 0x00A6, 0x00A7) + real consumers/notifications.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#define HR_OK                         ((HRESULT)0x00000000L)
#define HR_NOINTERFACE                ((HRESULT)0x80004002L)
#define HR_POINTER                    ((HRESULT)0x80004003L)

#define ERR_INVALID_PARAM             87u
#define ERR_NOACCESS                  998u

#define SPI_GETLOGICALDPIOVERRIDE     0x009Eu
#define SPI_SETLOGICALDPIOVERRIDE     0x009Fu
#define SPI_GETDESKTOPDPISCALING      0x00A5u
#define SPI_SETDESKTOPDPISCALING      0x00A6u
#define SPI_GETLOGICALDPIOVERRIDESTAT 0x00A7u

#define SPIF_UPDATEINIFILE_BIT        0x0001u
#define DC_GET_SOURCE_DPI_SCALE       ((UINT32)-3)
#define DC_SET_SOURCE_DPI_SCALE       ((UINT32)-4)

#ifndef WM_SETTINGCHANGE
#define WM_SETTINGCHANGE              0x001Au
#endif
#define SCF_SCALE_BIT                 ((WPARAM)1u)
#define SCALE_NOTIFY_MSG              0x8427u

typedef BOOL    (WINAPI *CanOverrideScaleFactorFn)(void);
typedef HRESULT (WINAPI *GetScalingOverrideFn)(unsigned char *);
typedef int     (WINAPI *GetScaleFactorForDeviceFn)(int);
typedef HRESULT (WINAPI *GetScaleFactorForMonitorFn)(HMONITOR, int *);
typedef HRESULT (WINAPI *GetScaleFactorForWindowFn)(HWND, UINT *);
typedef HRESULT (WINAPI *GetDpiForMonitorFn)(HMONITOR, int, UINT *, UINT *);
typedef HRESULT (WINAPI *RegisterScaleChangeSinkFn)(int, void *, DWORD *);
typedef HRESULT (WINAPI *RevokeScaleChangeNotificationsFn)(int, DWORD);
typedef HRESULT (WINAPI *RegisterScaleChangeSinkForWindowFn)(HWND, void *, DWORD *);
typedef HRESULT (WINAPI *RegisterScaleChangeNotificationsForWindowFn)(HWND, HWND, UINT, DWORD *);
typedef HRESULT (WINAPI *RevokeScaleChangeNotificationsForWindowFn)(HWND, DWORD);

typedef BOOL    (WINAPI *SystemParametersInfoWFn)(UINT, UINT, PVOID, UINT);
typedef BOOL    (WINAPI *SystemParametersInfoAFn)(UINT, UINT, PVOID, UINT);
typedef BOOL    (WINAPI *SystemParametersInfoForDpiFn)(UINT, UINT, PVOID, UINT, UINT);
typedef LONG    (WINAPI *DisplayConfigGetDeviceInfoFn)(void *);
typedef LONG    (WINAPI *DisplayConfigSetDeviceInfoFn)(const void *);
typedef UINT    (WINAPI *GetDpiForSystemFn)(void);
typedef HMONITOR (WINAPI *MonitorFromPointFn)(POINT, DWORD);
typedef ATOM    (WINAPI *RegisterClassExWFn)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *UnregisterClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *CreateWindowExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *DestroyWindowFn)(HWND);
typedef LRESULT (WINAPI *DefWindowProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *PeekMessageWFn)(LPMSG, HWND, UINT, UINT, UINT);

static DefWindowProcWFn g_def_wnd_proc = NULL;
static GetScalingOverrideFn g_get_override = NULL;
static CanOverrideScaleFactorFn g_can_override = NULL;
static SystemParametersInfoWFn g_spi_w = NULL;

static LONG g_setting_change_count = 0;
static WPARAM g_setting_change_wp = 0;
static LPARAM g_setting_change_lp = 0;
static int g_setting_change_seen_rel = 0;
static unsigned char g_setting_change_seen_ov = 0;
static int g_setting_change_reenter_step = 0x7fffffff;

static LRESULT CALLBACK scale157_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_SETTINGCHANGE) {
        g_setting_change_count++;
        g_setting_change_wp = wp;
        g_setting_change_lp = lp;
        if (g_spi_w) {
            int rel = 0;
            if (g_spi_w(SPI_GETLOGICALDPIOVERRIDE, 0, &rel, 0)) {
                g_setting_change_seen_rel = rel;
            }
        }
        if (g_get_override) {
            unsigned char ov = 0x5Au;
            if (g_get_override(&ov) == HR_OK) {
                g_setting_change_seen_ov = ov;
            }
        }
        if (g_setting_change_reenter_step != 0x7fffffff && g_spi_w) {
            int next = g_setting_change_reenter_step;
            g_setting_change_reenter_step = 0x7fffffff;
            g_spi_w(SPI_SETLOGICALDPIOVERRIDE, (UINT)next, NULL, SPIF_UPDATEINIFILE_BIT);
        }
        return 0;
    }
    return g_def_wnd_proc(hwnd, msg, wp, lp);
}

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const void *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *ScaleChanged)(void *, UINT);
} ScaleSinkVtbl;

typedef struct {
    const ScaleSinkVtbl *vtbl;
    LONG refs;
    UINT calls;
    UINT last_scale;
} MockScaleSink;

static HRESULT WINAPI sink_qi(void *self, const void *iid, void **out) {
    (void)self;
    (void)iid;
    if (out) *out = NULL;
    return HR_NOINTERFACE;
}

static ULONG WINAPI sink_addref(void *self) {
    MockScaleSink *s = (MockScaleSink *)self;
    return (ULONG)InterlockedIncrement(&s->refs);
}

static ULONG WINAPI sink_release(void *self) {
    MockScaleSink *s = (MockScaleSink *)self;
    return (ULONG)InterlockedDecrement(&s->refs);
}

static HRESULT WINAPI sink_changed(void *self, UINT scale) {
    MockScaleSink *s = (MockScaleSink *)self;
    s->last_scale = scale;
    s->calls++;
    if (g_can_override) {
        (void)g_can_override();
    }
    if (g_get_override) {
        unsigned char ov = 0;
        (void)g_get_override(&ov);
    }
    return HR_OK;
}

static const ScaleSinkVtbl g_sink_vtbl = {
    sink_qi, sink_addref, sink_release, sink_changed
};

static int query_ccd_dpi(DisplayConfigGetDeviceInfoFn fn, int out[3]) {
    uint32_t pkt[8];
    memset(pkt, 0, sizeof(pkt));
    pkt[0] = DC_GET_SOURCE_DPI_SCALE;
    pkt[1] = 32u;
    if (fn(pkt) != 0) return 0;
    out[0] = (int)pkt[5];
    out[1] = (int)pkt[6];
    out[2] = (int)pkt[7];
    return 1;
}

static LONG set_ccd_dpi(DisplayConfigSetDeviceInfoFn fn, int step) {
    uint32_t pkt[6];
    memset(pkt, 0, sizeof(pkt));
    pkt[0] = DC_SET_SOURCE_DPI_SCALE;
    pkt[1] = 24u;
    pkt[5] = (uint32_t)step;
    return fn(pkt);
}

int main(void) {
    HMODULE shcore = LoadLibraryW(L"shcore.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(shcore != NULL && user32 != NULL);

    // #225 and #226 are strictly ordinal-only (-noname) in shcore.dll.
    CHECK(GetProcAddress(shcore, "CanOverrideScaleFactor") == NULL);
    CHECK(GetProcAddress(shcore, "GetScalingOverride") == NULL);

    BIND_ORD(shcore, 225, CanOverrideScaleFactor, CanOverrideScaleFactorFn);
    BIND_ORD(shcore, 226, GetScalingOverride, GetScalingOverrideFn);
    BIND_ORD(shcore, 227, RegisterScaleChangeSink, RegisterScaleChangeSinkFn);
    BIND_ORD(shcore, 240, RegisterScaleChangeSinkForWindow, RegisterScaleChangeSinkForWindowFn);
    BIND_ORD(shcore, 244, GetScaleFactorForWindow, GetScaleFactorForWindowFn);
    BIND_ORD(shcore, 245, RegisterScaleChangeNotificationsForWindow, RegisterScaleChangeNotificationsForWindowFn);
    BIND_ORD(shcore, 246, RevokeScaleChangeNotificationsForWindow, RevokeScaleChangeNotificationsForWindowFn);
    BIND(shcore, GetScaleFactorForDevice, GetScaleFactorForDeviceFn);
    BIND(shcore, GetScaleFactorForMonitor, GetScaleFactorForMonitorFn);
    BIND(shcore, GetDpiForMonitor, GetDpiForMonitorFn);
    BIND(shcore, RevokeScaleChangeNotifications, RevokeScaleChangeNotificationsFn);

    BIND(user32, SystemParametersInfoW, SystemParametersInfoWFn);
    BIND(user32, SystemParametersInfoA, SystemParametersInfoAFn);
    BIND(user32, SystemParametersInfoForDpi, SystemParametersInfoForDpiFn);
    BIND(user32, DisplayConfigGetDeviceInfo, DisplayConfigGetDeviceInfoFn);
    BIND(user32, DisplayConfigSetDeviceInfo, DisplayConfigSetDeviceInfoFn);
    BIND(user32, GetDpiForSystem, GetDpiForSystemFn);
    BIND(user32, MonitorFromPoint, MonitorFromPointFn);
    BIND(user32, RegisterClassExW, RegisterClassExWFn);
    BIND(user32, UnregisterClassW, UnregisterClassWFn);
    BIND(user32, CreateWindowExW, CreateWindowExWFn);
    BIND(user32, DestroyWindow, DestroyWindowFn);
    BIND(user32, DefWindowProcW, DefWindowProcWFn);
    BIND(user32, PeekMessageW, PeekMessageWFn);

    g_def_wnd_proc = p_DefWindowProcW;
    g_get_override = GetScalingOverride;
    g_can_override = CanOverrideScaleFactor;
    g_spi_w = p_SystemParametersInfoW;

    // -----------------------------------------------------------------------
    // 1. Negative parameter, pointer, size, range, and ForDpi checks.
    // -----------------------------------------------------------------------
    void *ro = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(ro != NULL);

    CHECK(GetScalingOverride(NULL) == HR_POINTER);
    CHECK(GetScalingOverride((unsigned char *)ro) == HR_POINTER);

    SetLastError(0);
    CHECK(!p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, NULL, 0));
    CHECK(GetLastError() == ERR_INVALID_PARAM);

    SetLastError(0);
    CHECK(!p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, ro, 0));
    CHECK(GetLastError() == ERR_NOACCESS);

    int scratch[3] = { 0, 0, 0 };
    SetLastError(0);
    CHECK(!p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDESTAT, 0, scratch, 0));
    CHECK(GetLastError() == ERR_INVALID_PARAM);
    SetLastError(0);
    CHECK(!p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDESTAT, 8, scratch, 0));
    CHECK(GetLastError() == ERR_INVALID_PARAM);
    SetLastError(0);
    CHECK(!p_SystemParametersInfoW(SPI_GETDESKTOPDPISCALING, 16, scratch, 0));
    CHECK(GetLastError() == ERR_INVALID_PARAM);
    SetLastError(0);
    CHECK(!p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDESTAT, 12, NULL, 0));
    CHECK(GetLastError() == ERR_INVALID_PARAM);
    SetLastError(0);
    CHECK(!p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDESTAT, 12, ro, 0));
    CHECK(GetLastError() == ERR_NOACCESS);

    SetLastError(0);
    CHECK(!p_SystemParametersInfoW(SPI_SETLOGICALDPIOVERRIDE, (UINT)-12, NULL, 0));
    CHECK(GetLastError() == ERR_INVALID_PARAM);
    SetLastError(0);
    CHECK(!p_SystemParametersInfoW(SPI_SETLOGICALDPIOVERRIDE, 12u, NULL, SPIF_UPDATEINIFILE_BIT));
    CHECK(GetLastError() == ERR_INVALID_PARAM);
    SetLastError(0);
    CHECK(!p_SystemParametersInfoW(SPI_SETDESKTOPDPISCALING, (UINT)-12, NULL, SPIF_UPDATEINIFILE_BIT));
    CHECK(GetLastError() == ERR_INVALID_PARAM);

    int rel_tmp = 0;
    SetLastError(0);
    CHECK(!p_SystemParametersInfoForDpi(SPI_GETLOGICALDPIOVERRIDE, 0, &rel_tmp, 0, 96u));
    CHECK(GetLastError() == ERR_INVALID_PARAM);
    SetLastError(0);
    CHECK(!p_SystemParametersInfoForDpi(SPI_GETLOGICALDPIOVERRIDESTAT, 12, scratch, 0, 96u));
    CHECK(GetLastError() == ERR_INVALID_PARAM);

    CHECK(VirtualFree(ro, 0, MEM_RELEASE));

    // -----------------------------------------------------------------------
    // 2. Baseline unaligned SPI queries, single-byte #226 write, and #225.
    // -----------------------------------------------------------------------
    int ccd_base[3] = { 0, 0, 0 };
    CHECK(query_ccd_dpi(p_DisplayConfigGetDeviceInfo, ccd_base));
    const int min_rel = ccd_base[0];
    const int orig_rel = ccd_base[1];
    const int max_rel = ccd_base[2];
    CHECK(min_rel <= 0 && max_rel >= 0 && orig_rel >= min_rel && orig_rel <= max_rel);

    unsigned char raw12[14];
    memset(raw12, 0x5A, sizeof(raw12));
    CHECK(p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDESTAT, 12, raw12 + 1, 0));
    CHECK(raw12[0] == 0x5A && raw12[13] == 0x5A);
    int spi_info[3] = { 0, 0, 0 };
    memcpy(spi_info, raw12 + 1, sizeof(spi_info));
    CHECK(spi_info[0] == min_rel && spi_info[1] == orig_rel && spi_info[2] == max_rel);

    int spi_a5[3] = { 0, 0, 0 };
    CHECK(p_SystemParametersInfoA(SPI_GETDESKTOPDPISCALING, 12, spi_a5, 0));
    CHECK(spi_a5[0] == min_rel && spi_a5[1] == orig_rel && spi_a5[2] == max_rel);

    unsigned char raw4[6];
    memset(raw4, 0x3C, sizeof(raw4));
    CHECK(p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, raw4 + 1, 0));
    CHECK(raw4[0] == 0x3C && raw4[5] == 0x3C);
    int spi_rel = 0;
    memcpy(&spi_rel, raw4 + 1, sizeof(spi_rel));
    CHECK(spi_rel == orig_rel);

    CHECK(CanOverrideScaleFactor() == (max_rel > 0 ? 1 : 0));

    unsigned char raw1[3] = { 0xA5, 0xFF, 0xA5 };
    CHECK(GetScalingOverride(raw1 + 1) == HR_OK);
    CHECK(raw1[0] == 0xA5 && raw1[2] == 0xA5);
    CHECK(raw1[1] == (orig_rel > 0 ? 1u : 0u));

    // -----------------------------------------------------------------------
    // 3. Top-level window + #227/#240/#245 subscribers + live SPI override.
    // -----------------------------------------------------------------------
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = scale157_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroScale157Class";
    CHECK(p_RegisterClassExW(&wc) != 0);

    HWND hwnd = p_CreateWindowExW(
        0, wc.lpszClassName, L"Scale157", WS_OVERLAPPEDWINDOW,
        20, 20, 200, 160, NULL, NULL, hinst, NULL);
    CHECK(hwnd != NULL);

    MockScaleSink dev_sink = { &g_sink_vtbl, 1, 0, 0 };
    MockScaleSink win_sink = { &g_sink_vtbl, 1, 0, 0 };
    DWORD dev_cookie = 0, win_sink_cookie = 0, win_msg_cookie = 0;
    CHECK(RegisterScaleChangeSink(0, &dev_sink, &dev_cookie) == HR_OK);
    CHECK(dev_cookie != 0 && dev_sink.refs == 2);
    CHECK(RegisterScaleChangeSinkForWindow(hwnd, &win_sink, &win_sink_cookie) == HR_OK);
    CHECK(win_sink_cookie != 0 && win_sink.refs == 2);
    CHECK(RegisterScaleChangeNotificationsForWindow(hwnd, hwnd, SCALE_NOTIFY_MSG, &win_msg_cookie) == HR_OK);
    CHECK(win_msg_cookie != 0);

    POINT origin = { 0, 0 };
    HMONITOR hmon = p_MonitorFromPoint(origin, 1 /* MONITOR_DEFAULTTOPRIMARY */);
    CHECK(hmon != NULL);
    const int base_scale = p_GetScaleFactorForDevice(0);
    const UINT base_sys_dpi = p_GetDpiForSystem();

    // Dry-run SPI_SETLOGICALDPIOVERRIDE without SPIF_UPDATEINIFILE must not mutate or notify.
    g_setting_change_count = 0;
    if (max_rel > 0) {
        const int pos_step = (orig_rel == 1 && max_rel >= 2) ? 2 : 1;
        CHECK(p_SystemParametersInfoW(SPI_SETLOGICALDPIOVERRIDE, (UINT)pos_step, NULL, 0));
        CHECK(g_setting_change_count == 0);
        CHECK(dev_sink.calls == 0 && win_sink.calls == 0);
        CHECK(p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, &spi_rel, 0));
        CHECK(spi_rel == orig_rel);

        // Live write with SPIF_UPDATEINIFILE mutates guest display settings & notifies consumers.
        CHECK(p_SystemParametersInfoW(SPI_SETLOGICALDPIOVERRIDE, (UINT)pos_step, NULL, SPIF_UPDATEINIFILE_BIT));
        CHECK(p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, &spi_rel, 0));
        CHECK(spi_rel == pos_step);

        raw1[1] = 0xEE;
        CHECK(GetScalingOverride(raw1 + 1) == HR_OK);
        CHECK(raw1[0] == 0xA5 && raw1[1] == 1u && raw1[2] == 0xA5);

        int ccd_now[3] = { 0, 0, 0 };
        CHECK(query_ccd_dpi(p_DisplayConfigGetDeviceInfo, ccd_now));
        CHECK(ccd_now[1] == pos_step);

        int new_scale = p_GetScaleFactorForDevice(0);
        int mon_scale = 0;
        UINT win_scale = 0;
        UINT dpi_x = 0, dpi_y = 0;
        CHECK(p_GetScaleFactorForMonitor(hmon, &mon_scale) == HR_OK);
        CHECK(GetScaleFactorForWindow(hwnd, &win_scale) == HR_OK);
        CHECK(p_GetDpiForMonitor(hmon, 0 /* MDT_EFFECTIVE_DPI */, &dpi_x, &dpi_y) == HR_OK);
        CHECK(new_scale > base_scale);
        CHECK(mon_scale == new_scale);
        CHECK((int)win_scale == new_scale);
        CHECK(dpi_x == dpi_y && dpi_x > base_sys_dpi);
        CHECK(p_GetDpiForSystem() == dpi_x);

        // Notifications: WM_SETTINGCHANGE(0x9F, 0) + #227 + #240 + #245.
        CHECK(g_setting_change_count == 1);
        CHECK(g_setting_change_wp == (WPARAM)SPI_SETLOGICALDPIOVERRIDE);
        CHECK(g_setting_change_lp == 0);
        CHECK(g_setting_change_seen_rel == pos_step);
        CHECK(g_setting_change_seen_ov == 1u);
        CHECK(dev_sink.calls >= 1 && (int)dev_sink.last_scale == new_scale);
        CHECK(win_sink.calls >= 1 && (int)win_sink.last_scale == new_scale);

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(p_PeekMessageW(&msg, hwnd, SCALE_NOTIFY_MSG, SCALE_NOTIFY_MSG, PM_REMOVE));
        CHECK((msg.wParam & SCF_SCALE_BIT) != 0);

        // Re-entrant write inside WM_SETTINGCHANGE callback completes safely without deadlock.
        g_setting_change_reenter_step = orig_rel;
        CHECK(p_SystemParametersInfoW(SPI_SETLOGICALDPIOVERRIDE, (UINT)pos_step, NULL, SPIF_UPDATEINIFILE_BIT));
        CHECK(p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, &spi_rel, 0));
        CHECK(spi_rel == orig_rel);
        CHECK(GetScalingOverride(raw1 + 1) == HR_OK);
        CHECK(raw1[1] == (orig_rel > 0 ? 1u : 0u));

        // Bidirectional CCD DisplayConfigSetDeviceInfo is immediately observed by SPI 0x9E and #226.
        CHECK(set_ccd_dpi(p_DisplayConfigSetDeviceInfo, pos_step) == 0);
        CHECK(p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, &spi_rel, 0));
        CHECK(spi_rel == pos_step);
        CHECK(GetScalingOverride(raw1 + 1) == HR_OK);
        CHECK(raw1[1] == 1u);
    }

    // If display supports negative relative step, verify signed `rel > 0` yields 0 from #226.
    if (min_rel < 0) {
        CHECK(p_SystemParametersInfoW(SPI_SETLOGICALDPIOVERRIDE, (UINT)-1, NULL, SPIF_UPDATEINIFILE_BIT));
        CHECK(p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, &spi_rel, 0));
        CHECK(spi_rel == -1);
        raw1[1] = 0xDD;
        CHECK(GetScalingOverride(raw1 + 1) == HR_OK);
        CHECK(raw1[0] == 0xA5 && raw1[1] == 0u && raw1[2] == 0xA5);
    }

    // Monitor-bounds out-of-range check (below min_rel or above max_rel) fails cleanly.
    int cur_before_oob = 0;
    CHECK(p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, &cur_before_oob, 0));
    int oob_step = (min_rel > -11) ? (min_rel - 1) : (max_rel + 1);
    SetLastError(0);
    CHECK(!p_SystemParametersInfoW(SPI_SETLOGICALDPIOVERRIDE, (UINT)oob_step, NULL, SPIF_UPDATEINIFILE_BIT));
    CHECK(GetLastError() == ERR_INVALID_PARAM);
    CHECK(p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, &spi_rel, 0));
    CHECK(spi_rel == cur_before_oob);

    // Restore original override via 0x00A6 (SPI_SETDESKTOPDPISCALING).
    CHECK(p_SystemParametersInfoW(SPI_SETDESKTOPDPISCALING, (UINT)orig_rel, NULL, SPIF_UPDATEINIFILE_BIT));
    CHECK(p_SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, &spi_rel, 0));
    CHECK(spi_rel == orig_rel);
    CHECK(p_GetScaleFactorForDevice(0) == base_scale);
    CHECK(p_GetDpiForSystem() == base_sys_dpi);

    CHECK(p_RevokeScaleChangeNotifications(0, dev_cookie) == HR_OK);
    CHECK(RevokeScaleChangeNotificationsForWindow(hwnd, win_sink_cookie) == HR_OK);
    CHECK(RevokeScaleChangeNotificationsForWindow(hwnd, win_msg_cookie) == HR_OK);
    CHECK(dev_sink.refs == 1 && win_sink.refs == 1);
    CHECK(p_DestroyWindow(hwnd));
    CHECK(p_UnregisterClassW(wc.lpszClassName, hinst));

    puts("PASS zero_scale157");
    return 0;
}
