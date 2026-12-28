// Dynamic Win64 guest verification for win32u::display_more (7 syscalls):
// - NtUserSetDisplayConfig
// - NtUserDisplayConfigSetDeviceInfo (plus user32!DisplayConfigSetDeviceInfo)
// - NtGdiDDCCISaveCurrentSettings
// - NtGdiGetDCDpiScaleValue
// - NtGdiGetBitmapDpiScaleValue
// - NtGdiScaleRgn
// - NtGdiScaleValues
#undef _WIN32_WINNT
#include "check.h"
#include <limits.h>
#include <stddef.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

typedef LONG NTSTATUS;
#define NT_STATUS_SUCCESS           ((NTSTATUS)0x00000000L)
#define NT_STATUS_UNSUCCESSFUL      ((NTSTATUS)0xC0000001L)
#define NT_STATUS_INVALID_HANDLE    ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER ((NTSTATUS)0xC000000DL)
#define NT_STATUS_NOT_SUPPORTED     ((NTSTATUS)0xC00000BBL)

#define ERR_INVALID_PARAM   87L
#define ERR_NOT_SUPPORTED   50L
#define ERR_BAD_CONFIG      1610L

#ifndef SIMPLEREGION
#define SIMPLEREGION 2
#endif

#define QDC_ONLY_ACTIVE_PATHS       0x00000002u
#define QDC_VIRTUAL_MODE_AWARE      0x00000010u

#define SDC_TOPOLOGY_INTERNAL       0x00000001u
#define SDC_TOPOLOGY_EXTEND         0x00000004u
#define SDC_USE_SUPPLIED            0x00000020u
#define SDC_VALIDATE                0x00000040u
#define SDC_APPLY                   0x00000080u
#define SDC_SAVE_TO_DATABASE        0x00000200u
#define SDC_VIRTUAL_MODE_AWARE      0x00008000u

#define DC_TARGET_FORCED_BOOT       0x00000004u

#define DC_SET_TARGET_PERSISTENCE   5u
#define DC_GET_SUPPORT_VIRT_RES     7u
#define DC_SET_SUPPORT_VIRT_RES     8u
#define DC_SET_ADV_COLOR_STATE      10u
#define DC_SET_MON_SPECIALIZATION   13u
#define DC_SET_HDR_STATE            16u
#define DC_SET_WCG_STATE            18u
#define DC_GET_SOURCE_DPI_SCALE     ((UINT32)-3)
#define DC_SET_SOURCE_DPI_SCALE     ((UINT32)-4)

#define DC_PATH_INFO_SIZE           72u
#define DC_MODE_INFO_SIZE           64u
#define DC_SET_MON_SPEC_SIZE        312u

typedef struct {
    HANDLE hPhysicalMonitor;
    WCHAR  szPhysicalMonitorDescription[128];
} PhysMon;

typedef LONG     (WINAPI *NtSetDispCfgFn)(UINT32, const void *, UINT32, const void *, UINT32);
typedef NTSTATUS (WINAPI *NtDispCfgSetInfoFn)(const void *);
typedef NTSTATUS (WINAPI *NtDispCfgGetInfoFn)(void *);
typedef LONG     (WINAPI *NtGetDispCfgSizesFn)(UINT32, UINT32 *, UINT32 *);
typedef LONG     (WINAPI *NtQueryDispCfgFn)(UINT32, UINT32 *, void *, UINT32 *, void *, UINT32 *);
typedef BOOL     (WINAPI *NtGetDpiMonFn)(HMONITOR, UINT, UINT *, UINT *);
typedef NTSTATUS (WINAPI *NtGdiHandleStatusFn)(HANDLE);
typedef LONG     (WINAPI *NtGdiDcScaleFn)(HDC);
typedef LONG     (WINAPI *NtGdiBmpScaleFn)(HBITMAP);
typedef BOOL     (WINAPI *NtGdiScaleRgnFn)(HDC, HRGN);
typedef BOOL     (WINAPI *NtGdiScaleValsFn)(HDC, LONG *, ULONG);

typedef LONG     (WINAPI *DispCfgSetInfoFn)(const void *);
typedef int      (WINAPI *GetSysMetricsFn)(int);
typedef HMONITOR (WINAPI *MonFromPtFn)(POINT, DWORD);
typedef BOOL (WINAPI *ShellWindowFn)(HWND);
typedef BOOL (WINAPI *MonitorInfoFn)(HMONITOR, LPMONITORINFO);
typedef NTSTATUS (WINAPI *WorkAreaFn)(HMONITOR, const RECT *);
typedef ULONG (WINAPI *OwnerRectFn)(HWND, HMONITOR, LONG, RECT *);
typedef BOOL     (WINAPI *EnumDispSettingsWFn)(LPCWSTR, DWORD, DEVMODEW *);
typedef HANDLE   (WINAPI *SetThreadDpiCtxFn)(HANDLE);
typedef ATOM     (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL     (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT  (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef HDC      (WINAPI *GetDcFn)(HWND);
typedef int      (WINAPI *RelDcFn)(HWND, HDC);

typedef HDC      (WINAPI *CreateCompatDcFn)(HDC);
typedef HBITMAP  (WINAPI *CreateCompatBmpFn)(HDC, int, int);
typedef HGDIOBJ  (WINAPI *SelectObjFn)(HDC, HGDIOBJ);
typedef HRGN     (WINAPI *CreateRectRgnFn)(int, int, int, int);
typedef int      (WINAPI *GetRgnBoxFn)(HRGN, RECT *);
typedef BOOL     (WINAPI *DeleteObjFn)(HGDIOBJ);
typedef BOOL     (WINAPI *DeleteDcFn)(HDC);
typedef BOOL     (WINAPI *GetPhysMonsFromHMonFn)(HMONITOR, DWORD, PhysMon *);

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static int32_t rd_i32(const unsigned char *p, size_t off) {
    int32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE g32  = LoadLibraryA("gdi32.dll");
    HMODULE dxv  = LoadLibraryA("dxva2.dll");
    CHECK(w32u && u32 && g32 && dxv);

    BIND(w32u, NtUserSetMonitorWorkArea, WorkAreaFn);
    BIND(w32u, NtUserGetOwnerTransformedMonitorRect, OwnerRectFn);
    BIND(u32, SetShellWindow, ShellWindowFn);
    BIND(u32, GetMonitorInfoW, MonitorInfoFn);
    OwnerRectFn owner_rect = (OwnerRectFn)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2559));
    CHECK(owner_rect);
    BIND(w32u, NtUserSetDisplayConfig, NtSetDispCfgFn);
    BIND(w32u, NtUserDisplayConfigSetDeviceInfo, NtDispCfgSetInfoFn);
    BIND(w32u, NtGdiDDCCISaveCurrentSettings, NtGdiHandleStatusFn);
    BIND(w32u, NtGdiGetDCDpiScaleValue, NtGdiDcScaleFn);
    BIND(w32u, NtGdiGetBitmapDpiScaleValue, NtGdiBmpScaleFn);
    BIND(w32u, NtGdiScaleRgn, NtGdiScaleRgnFn);
    BIND(w32u, NtGdiScaleValues, NtGdiScaleValsFn);

    // Bind sibling observers.
    BIND(w32u, NtUserGetDisplayConfigBufferSizes, NtGetDispCfgSizesFn);
    BIND(w32u, NtUserQueryDisplayConfig, NtQueryDispCfgFn);
    BIND(w32u, NtUserDisplayConfigGetDeviceInfo, NtDispCfgGetInfoFn);
    BIND(w32u, NtUserGetDpiForMonitor, NtGetDpiMonFn);
    BIND(w32u, NtGdiDestroyPhysicalMonitor, NtGdiHandleStatusFn);

    BIND(u32, DisplayConfigSetDeviceInfo, DispCfgSetInfoFn);
    BIND(u32, GetSystemMetrics, GetSysMetricsFn);
    BIND(u32, MonitorFromPoint, MonFromPtFn);
    BIND(u32, EnumDisplaySettingsW, EnumDispSettingsWFn);
    BIND(u32, SetThreadDpiAwarenessContext, SetThreadDpiCtxFn);
    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, GetDC, GetDcFn);
    BIND(u32, ReleaseDC, RelDcFn);

    BIND(g32, CreateCompatibleDC, CreateCompatDcFn);
    BIND(g32, CreateCompatibleBitmap, CreateCompatBmpFn);
    BIND(g32, SelectObject, SelectObjFn);
    BIND(g32, CreateRectRgn, CreateRectRgnFn);
    BIND(g32, GetRgnBox, GetRgnBoxFn);
    BIND(g32, DeleteObject, DeleteObjFn);
    BIND(g32, DeleteDC, DeleteDcFn);

    BIND(dxv, GetPhysicalMonitorsFromHMONITOR, GetPhysMonsFromHMonFn);
    typedef BOOL (WINAPI *SetBrightnessFn)(HANDLE, DWORD);
    typedef BOOL (WINAPI *GetBrightnessFn)(HANDLE, DWORD *, DWORD *, DWORD *);
    BIND(dxv, SetMonitorBrightness, SetBrightnessFn);
    BIND(dxv, GetMonitorBrightness, GetBrightnessFn);

    // =========================================================================
    // 1. NtUserSetDisplayConfig (validate, apply, reject bad mode, restore)
    // =========================================================================
    UINT32 np_virt = 0, nm_virt = 0;
    CHECK(NtUserGetDisplayConfigBufferSizes(
              QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE,
              &np_virt,
              &nm_virt) == 0);
    CHECK(np_virt >= 1 && nm_virt == np_virt * 3);

    size_t paths_bytes = (size_t)np_virt * DC_PATH_INFO_SIZE;
    size_t modes_bytes = (size_t)nm_virt * DC_MODE_INFO_SIZE;
    unsigned char *paths_raw = (unsigned char *)HeapAlloc(GetProcessHeap(), 0, paths_bytes + 2);
    unsigned char *modes_raw = (unsigned char *)HeapAlloc(GetProcessHeap(), 0, modes_bytes + 2);
    CHECK(paths_raw && modes_raw);
    memset(paths_raw, 0x31, paths_bytes + 2);
    memset(modes_raw, 0x52, modes_bytes + 2);
    unsigned char *paths = paths_raw + 1; // unaligned
    unsigned char *modes = modes_raw + 1; // unaligned

    CHECK(NtUserQueryDisplayConfig(
              QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE,
              &np_virt,
              paths,
              &nm_virt,
              modes,
              NULL) == 0);

    // Negative flag and pointer checks.
    CHECK(NtUserSetDisplayConfig(
              np_virt, paths, nm_virt, modes,
              SDC_VALIDATE | SDC_APPLY | SDC_USE_SUPPLIED | SDC_VIRTUAL_MODE_AWARE)
          == ERR_INVALID_PARAM);
    CHECK(NtUserSetDisplayConfig(
              np_virt, paths, nm_virt, modes,
              SDC_VALIDATE | SDC_USE_SUPPLIED)
          == ERR_INVALID_PARAM);
    CHECK(NtUserSetDisplayConfig(0, NULL, 0, NULL, SDC_APPLY | SDC_USE_SUPPLIED)
          == ERR_INVALID_PARAM);
    CHECK(NtUserSetDisplayConfig(
              np_virt, paths, nm_virt, modes,
              SDC_VALIDATE | SDC_USE_SUPPLIED | SDC_VIRTUAL_MODE_AWARE) == 0);

    // Query non-virtual active paths/modes and read adapter LUID + native size.
    UINT32 np = np_virt, nm = nm_virt;
    CHECK(NtUserQueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &np, paths, &nm, modes, NULL) == 0);
    CHECK(np == np_virt && nm == np * 2);
    uint64_t luid = rd_u64(paths, 0);
    CHECK(luid != 0);
    uint32_t orig_w = rd_u32(modes, 16);
    uint32_t orig_h = rd_u32(modes, 20);
    CHECK(orig_w > 0 && orig_h > 0);

    // Find a distinct supported mode for the primary monitor to verify guest apply/restore.
    uint32_t alt_w = 0, alt_h = 0;
    for (DWORD idx = 0; idx < 256; idx++) {
        DEVMODEW dm;
        memset(&dm, 0, sizeof(dm));
        dm.dmSize = sizeof(dm);
        if (!EnumDisplaySettingsW(NULL, idx, &dm)) {
            break;
        }
        if (dm.dmPelsWidth > 0 && dm.dmPelsHeight > 0 &&
            (dm.dmPelsWidth != orig_w || dm.dmPelsHeight != orig_h)) {
            alt_w = dm.dmPelsWidth;
            alt_h = dm.dmPelsHeight;
            break;
        }
    }

    if (np == 1 && alt_w > 0 && alt_h > 0) {
        // Clear target mode index and refresh rate on path 0 so source mode drives validation/application.
        wr_u32(paths, 32, 0xFFFFFFFFu);
        wr_u32(paths, 48, 0);
        wr_u32(paths, 52, 0);
        wr_u32(modes, 16, alt_w);
        wr_u32(modes, 20, alt_h);
        CHECK(NtUserSetDisplayConfig(np, paths, 1, modes, SDC_VALIDATE | SDC_USE_SUPPLIED) == 0);
        CHECK(GetSystemMetrics(0 /* SM_CXSCREEN */) == (int)orig_w);

        CHECK(NtUserSetDisplayConfig(np, paths, 1, modes, SDC_APPLY | SDC_USE_SUPPLIED) == 0);
        CHECK(GetSystemMetrics(0 /* SM_CXSCREEN */) == (int)alt_w);
        CHECK(GetSystemMetrics(1 /* SM_CYSCREEN */) == (int)alt_h);

        // Unsupported mode fails atomically with ERROR_BAD_CONFIGURATION.
        wr_u32(modes, 16, 1291);
        CHECK(NtUserSetDisplayConfig(
                  np, paths, 1, modes,
                  SDC_APPLY | SDC_USE_SUPPLIED | SDC_SAVE_TO_DATABASE) == ERR_BAD_CONFIG);
        CHECK(GetSystemMetrics(0 /* SM_CXSCREEN */) == (int)alt_w);

        // Restore saved database topology.
        CHECK(NtUserSetDisplayConfig(0, NULL, 0, NULL, SDC_TOPOLOGY_INTERNAL | SDC_APPLY) == 0);
        CHECK(GetSystemMetrics(0 /* SM_CXSCREEN */) == (int)orig_w);
        CHECK(GetSystemMetrics(1 /* SM_CYSCREEN */) == (int)orig_h);
    } else {
        UINT32 topo_flag = (np > 1) ? SDC_TOPOLOGY_EXTEND : SDC_TOPOLOGY_INTERNAL;
        CHECK(NtUserSetDisplayConfig(0, NULL, 0, NULL, topo_flag | SDC_VALIDATE) == 0);
    }
    CHECK(paths_raw[0] == 0x31 && paths_raw[paths_bytes + 1] == 0x31);
    CHECK(modes_raw[0] == 0x52 && modes_raw[modes_bytes + 1] == 0x52);

    // =========================================================================
    // 2. NtUserDisplayConfigSetDeviceInfo & user32!DisplayConfigSetDeviceInfo
    // =========================================================================
    CHECK(NtUserDisplayConfigSetDeviceInfo(NULL) == NT_STATUS_UNSUCCESSFUL);
    CHECK(DisplayConfigSetDeviceInfo(NULL) == ERR_INVALID_PARAM);

    unsigned char pkt_raw[DC_SET_MON_SPEC_SIZE + 8];
    memset(pkt_raw, 0xAA, sizeof(pkt_raw));
    unsigned char *pkt = pkt_raw + 1; // unaligned

    // Undersized header (<20) and undersized payload (20 < 24).
    wr_u32(pkt, 0, DC_SET_TARGET_PERSISTENCE);
    wr_u32(pkt, 4, 16);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_UNSUCCESSFUL);
    CHECK(DisplayConfigSetDeviceInfo(pkt) == ERR_INVALID_PARAM);

    wr_u32(pkt, 4, 20);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_INVALID_PARAMETER);

    // GET_* type or unknown type rejected.
    wr_u32(pkt, 0, DC_GET_SUPPORT_VIRT_RES);
    wr_u32(pkt, 4, 24);
    wr_u64(pkt, 8, luid);
    wr_u32(pkt, 16, 0);
    wr_u32(pkt, 20, 0);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_INVALID_PARAMETER);

    wr_u32(pkt, 0, 9999);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_INVALID_PARAMETER);

    // Strict LUID check: zero and mismatched LUIDs fail on syscall.
    wr_u32(pkt, 0, DC_SET_TARGET_PERSISTENCE);
    wr_u64(pkt, 8, 0);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_UNSUCCESSFUL);
    wr_u64(pkt, 8, luid ^ 0x5555ULL);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_UNSUCCESSFUL);

    // Invalid target ID and non-zero reserved bits rejected.
    wr_u64(pkt, 8, luid);
    wr_u32(pkt, 16, 99);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_UNSUCCESSFUL);
    wr_u32(pkt, 16, 0);
    wr_u32(pkt, 20, 0x4);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_INVALID_PARAMETER);
    CHECK(DisplayConfigSetDeviceInfo(pkt) == ERR_INVALID_PARAM);

    // Hardware-unsupported SDR/specialization setters return STATUS_NOT_SUPPORTED / ERROR_NOT_SUPPORTED.
    {
        static const UINT32 unsup_types[3] = {
            DC_SET_ADV_COLOR_STATE,
            DC_SET_HDR_STATE,
            DC_SET_WCG_STATE,
        };
        for (size_t i = 0; i < 3; i++) {
            wr_u32(pkt, 0, unsup_types[i]);
            wr_u32(pkt, 4, 24);
            wr_u64(pkt, 8, luid);
            wr_u32(pkt, 16, 0);
            wr_u32(pkt, 20, 1);
            CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_NOT_SUPPORTED);
            CHECK(DisplayConfigSetDeviceInfo(pkt) == ERR_NOT_SUPPORTED);
        }
        wr_u32(pkt, 0, DC_SET_MON_SPECIALIZATION);
        wr_u32(pkt, 4, 24);
        CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_INVALID_PARAMETER);
        memset(pkt, 0, DC_SET_MON_SPEC_SIZE);
        wr_u32(pkt, 0, DC_SET_MON_SPECIALIZATION);
        wr_u32(pkt, 4, DC_SET_MON_SPEC_SIZE);
        wr_u64(pkt, 8, luid);
        wr_u32(pkt, 16, 0);
        CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_NOT_SUPPORTED);
        CHECK(DisplayConfigSetDeviceInfo(pkt) == ERR_NOT_SUPPORTED);
    }

    // SET_TARGET_PERSISTENCE (5) observed in NtUserQueryDisplayConfig statusFlags.
    wr_u32(pkt, 0, DC_SET_TARGET_PERSISTENCE);
    wr_u32(pkt, 4, 24);
    wr_u64(pkt, 8, luid);
    wr_u32(pkt, 16, 0);
    wr_u32(pkt, 20, 1);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_SUCCESS);
    np = np_virt;
    nm = nm_virt;
    CHECK(NtUserQueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &np, paths, &nm, modes, NULL) == 0);
    CHECK((rd_u32(paths, 64) & DC_TARGET_FORCED_BOOT) != 0);
    wr_u32(pkt, 20, 0);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_SUCCESS);
    np = np_virt;
    nm = nm_virt;
    CHECK(NtUserQueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &np, paths, &nm, modes, NULL) == 0);
    CHECK((rd_u32(paths, 64) & DC_TARGET_FORCED_BOOT) == 0);

    // SET_SUPPORT_VIRTUAL_RESOLUTION (8) observed in NtUserDisplayConfigGetDeviceInfo (7).
    wr_u32(pkt, 0, DC_SET_SUPPORT_VIRT_RES);
    wr_u32(pkt, 4, 24);
    wr_u64(pkt, 8, luid);
    wr_u32(pkt, 16, 0);
    wr_u32(pkt, 20, 1);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_SUCCESS);

    unsigned char get_vr[24];
    memset(get_vr, 0, sizeof(get_vr));
    wr_u32(get_vr, 0, DC_GET_SUPPORT_VIRT_RES);
    wr_u32(get_vr, 4, 24);
    wr_u64(get_vr, 8, luid);
    wr_u32(get_vr, 16, 0);
    CHECK(NtUserDisplayConfigGetDeviceInfo(get_vr) == NT_STATUS_SUCCESS);
    CHECK(rd_u32(get_vr, 20) == 1);

    wr_u32(pkt, 20, 0);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_SUCCESS);
    CHECK(NtUserDisplayConfigGetDeviceInfo(get_vr) == NT_STATUS_SUCCESS);
    CHECK(rd_u32(get_vr, 20) == 0);

    // SET_SOURCE_DPI_SCALE (-4) observed via GET_SOURCE_DPI_SCALE (-3) & NtUserGetDpiForMonitor.
    unsigned char get_dpi[32];
    memset(get_dpi, 0, sizeof(get_dpi));
    wr_u32(get_dpi, 0, DC_GET_SOURCE_DPI_SCALE);
    wr_u32(get_dpi, 4, 32);
    wr_u64(get_dpi, 8, luid);
    wr_u32(get_dpi, 16, 0);
    CHECK(NtUserDisplayConfigGetDeviceInfo(get_dpi) == NT_STATUS_SUCCESS);
    int32_t min_rel  = rd_i32(get_dpi, 20);
    int32_t orig_rel = rd_i32(get_dpi, 24);
    int32_t max_rel  = rd_i32(get_dpi, 28);
    CHECK(min_rel <= orig_rel && orig_rel <= max_rel);
    int32_t rec_idx  = -min_rel;
    int32_t step_100 = 0 - rec_idx;
    int32_t step_200 = 4 - rec_idx;
    int32_t step_300 = 7 - rec_idx;
    CHECK(step_100 >= min_rel && step_200 <= max_rel && step_300 <= max_rel);

    wr_u32(pkt, 0, DC_SET_SOURCE_DPI_SCALE);
    wr_u32(pkt, 4, 24);
    wr_u64(pkt, 8, luid);
    wr_u32(pkt, 16, 0);
    wr_i32(pkt, 20, min_rel - 1);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_INVALID_PARAMETER);
    wr_i32(pkt, 20, max_rel + 1);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_INVALID_PARAMETER);

    // Step primary source to 200% (192 DPI).
    wr_i32(pkt, 20, step_200);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_SUCCESS);
    CHECK(NtUserDisplayConfigGetDeviceInfo(get_dpi) == NT_STATUS_SUCCESS);
    CHECK(rd_i32(get_dpi, 24) == step_200);

    POINT origin = { 0, 0 };
    HMONITOR hmon = MonitorFromPoint(origin, 1 /* MONITOR_DEFAULTTOPRIMARY */);
    CHECK(hmon != NULL);
    UINT dx = 0, dy = 0;
    CHECK(NtUserGetDpiForMonitor(hmon, 0, &dx, &dy));
    CHECK(dx == 192 && dy == 192);
    CHECK(pkt_raw[0] == 0xAA);

    // =========================================================================
    // 3. NtGdiGetDCDpiScaleValue, NtGdiGetBitmapDpiScaleValue,
    //    NtGdiScaleRgn, NtGdiScaleValues
    // =========================================================================
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroDispConfigGdiScaleCls";
    CHECK(RegisterClassExW(&wc) != 0);

    HRGN rgn = CreateRectRgn(10, -5, 30, 15);
    CHECK(rgn != NULL);

    // Invalid handles and pointers.
    CHECK(NtGdiGetDCDpiScaleValue(NULL) == 0);
    CHECK(NtGdiGetDCDpiScaleValue((HDC)(ULONG_PTR)0xDEADu) == 0);
    CHECK(NtGdiGetDCDpiScaleValue((HDC)rgn) == 0);
    CHECK(NtGdiGetBitmapDpiScaleValue(NULL) == 1);
    CHECK(NtGdiGetBitmapDpiScaleValue((HBITMAP)(ULONG_PTR)0xDEADu) == 1);
    CHECK(!NtGdiScaleRgn(NULL, rgn));
    CHECK(!NtGdiScaleValues(NULL, NULL, 1));

    // Per-Monitor V2 window -> GDI scale factor is 1.
    HANDLE old_dpi_ctx = SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-4);
    HWND pm2_hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"PM2", WS_POPUP,
        10, 10, 200, 120, NULL, NULL, hinst, NULL);
    CHECK(pm2_hwnd != NULL);
    MONITORINFO mi = {0};
    mi.cbSize = sizeof(mi);
    CHECK(GetMonitorInfoW(hmon, &mi));
    BYTE rc_raw[sizeof(RECT) + 2];
    memset(rc_raw, 0xa5, sizeof(rc_raw));
    RECT *unaligned_rc = (RECT *)(void *)(rc_raw + 1);
    CHECK(!owner_rect(pm2_hwnd, hmon, 1, unaligned_rc));
    CHECK(owner_rect(pm2_hwnd, hmon, 0, unaligned_rc));
    CHECK(!memcmp(rc_raw + 1, &mi.rcMonitor, sizeof(RECT)));
    CHECK(rc_raw[0] == 0xa5 && rc_raw[sizeof(rc_raw) - 1] == 0xa5);
    RECT initial_work = mi.rcWork;
    RECT proposed = initial_work;
    proposed.bottom -= 10;
    memcpy(rc_raw + 1, &proposed, sizeof(proposed));
    CHECK(NtUserSetMonitorWorkArea(hmon, unaligned_rc) == (NTSTATUS)0xc0000022u);
    CHECK(SetShellWindow(pm2_hwnd));
    CHECK(NtUserSetMonitorWorkArea(hmon, unaligned_rc) == NT_STATUS_SUCCESS);
    CHECK(GetMonitorInfoW(hmon, &mi) && !memcmp(&mi.rcWork, &proposed, sizeof(RECT)));
    CHECK(NtUserGetOwnerTransformedMonitorRect(pm2_hwnd, hmon, 0, unaligned_rc));
    CHECK(!memcmp(rc_raw + 1, &mi.rcMonitor, sizeof(RECT)));
    CHECK(NtUserSetMonitorWorkArea(hmon, &initial_work) == NT_STATUS_SUCCESS);
    HDC pm2_dc = GetDC(pm2_hwnd);
    CHECK(pm2_dc != NULL);
    CHECK(NtGdiGetDCDpiScaleValue(pm2_dc) == 1);
    CHECK(!NtGdiScaleRgn(pm2_dc, NULL));
    CHECK(NtGdiScaleRgn(pm2_dc, rgn));
    RECT box;
    CHECK(GetRgnBox(rgn, &box) == SIMPLEREGION);
    CHECK(box.left == 10 && box.top == -5 && box.right == 30 && box.bottom == 15);
    CHECK(NtGdiScaleValues(pm2_dc, NULL, 0));
    CHECK(!NtGdiScaleValues(pm2_dc, NULL, 1));
    LONG v_one[2] = { 7, -12 };
    CHECK(NtGdiScaleValues(pm2_dc, v_one, 2));
    CHECK(v_one[0] == 7 && v_one[1] == -12);

    // UNAWARE_GDISCALED (-5) window + memory DC + bitmap at 200% (192 DPI) -> scale 2.
    CHECK(SetThreadDpiAwarenessContext((HANDLE)(LONG_PTR)-5) != NULL);
    HWND gdi_hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"GdiScaled", WS_POPUP,
        20, 20, 200, 120, NULL, NULL, hinst, NULL);
    CHECK(gdi_hwnd != NULL);
    HDC gdi_dc = GetDC(gdi_hwnd);
    CHECK(gdi_dc != NULL);
    CHECK(NtGdiGetDCDpiScaleValue(gdi_dc) == 2);

    HDC mem_dc = CreateCompatibleDC(gdi_dc);
    HBITMAP hbm = CreateCompatibleBitmap(gdi_dc, 16, 16);
    CHECK(mem_dc && hbm);
    CHECK(NtGdiGetDCDpiScaleValue(mem_dc) == 2);
    CHECK(NtGdiGetBitmapDpiScaleValue(hbm) == 1);
    HGDIOBJ prev_bmp = SelectObject(mem_dc, hbm);
    CHECK(prev_bmp != NULL);
    CHECK(NtGdiGetBitmapDpiScaleValue(hbm) == 2);
    CHECK(!NtGdiScaleRgn(gdi_dc, (HRGN)hbm));

    // Scale region by 2x and observe via GetRgnBox.
    CHECK(NtGdiScaleRgn(gdi_dc, rgn));
    CHECK(GetRgnBox(rgn, &box) == SIMPLEREGION);
    CHECK(box.left == 20 && box.top == -10 && box.right == 60 && box.bottom == 30);

    // Scale unaligned LONG array by 2x without touching guard bytes.
    unsigned char vals_raw[18];
    memset(vals_raw, 0x77, sizeof(vals_raw));
    wr_i32(vals_raw, 1, 7);
    wr_i32(vals_raw, 5, -12);
    wr_i32(vals_raw, 9, 0);
    wr_i32(vals_raw, 13, 50);
    CHECK(NtGdiScaleValues(gdi_dc, (LONG *)(vals_raw + 1), 4));
    CHECK(rd_i32(vals_raw, 1) == 14);
    CHECK(rd_i32(vals_raw, 5) == -24);
    CHECK(rd_i32(vals_raw, 9) == 0);
    CHECK(rd_i32(vals_raw, 13) == 100);
    CHECK(vals_raw[0] == 0x77 && vals_raw[17] == 0x77);

    // Overflow fails atomically without modifying caller values or region.
    LONG ovf[2] = { 5, INT_MAX };
    CHECK(!NtGdiScaleValues(gdi_dc, ovf, 2));
    CHECK(ovf[0] == 5 && ovf[1] == INT_MAX);
    HRGN big_rgn = CreateRectRgn(0, 0, INT_MAX, 10);
    CHECK(big_rgn != NULL);
    CHECK(!NtGdiScaleRgn(gdi_dc, big_rgn));
    CHECK(GetRgnBox(big_rgn, &box) == SIMPLEREGION);
    CHECK(box.left == 0 && box.top == 0 && box.right == INT_MAX && box.bottom == 10);

    // Dynamic CCD DPI scale updates propagate directly to DC & bitmap scale queries.
    wr_u32(pkt, 0, DC_SET_SOURCE_DPI_SCALE);
    wr_u32(pkt, 4, 24);
    wr_u64(pkt, 8, luid);
    wr_u32(pkt, 16, 0);
    wr_i32(pkt, 20, step_300); // 300% = 288 DPI -> 3x
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_SUCCESS);
    CHECK(NtGdiGetDCDpiScaleValue(gdi_dc) == 3);
    CHECK(NtGdiGetBitmapDpiScaleValue(hbm) == 3);

    wr_i32(pkt, 20, step_100); // 100% = 96 DPI -> 1x
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_SUCCESS);
    CHECK(NtGdiGetDCDpiScaleValue(gdi_dc) == 1);
    CHECK(NtGdiGetBitmapDpiScaleValue(hbm) == 1);

    // Restore original source DPI scale and thread DPI awareness context.
    wr_i32(pkt, 20, orig_rel);
    CHECK(NtUserDisplayConfigSetDeviceInfo(pkt) == NT_STATUS_SUCCESS);
    if (old_dpi_ctx) {
        CHECK(SetThreadDpiAwarenessContext(old_dpi_ctx) != NULL);
    }

    CHECK(SelectObject(mem_dc, prev_bmp) == hbm);
    CHECK(NtGdiGetBitmapDpiScaleValue(hbm) == 1);
    CHECK(DeleteObject(big_rgn));
    CHECK(DeleteObject(rgn));
    CHECK(DeleteObject(hbm));
    CHECK(DeleteDC(mem_dc));
    CHECK(ReleaseDC(gdi_hwnd, gdi_dc) == 1);
    CHECK(ReleaseDC(pm2_hwnd, pm2_dc) == 1);
    CHECK(DestroyWindow(gdi_hwnd));
    CHECK(DestroyWindow(pm2_hwnd));
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));

    // =========================================================================
    // 4. NtGdiDDCCISaveCurrentSettings (live dxva2 handle + LastError preserved)
    // =========================================================================
    SetLastError(0x1357u);
    CHECK(NtGdiDDCCISaveCurrentSettings(NULL) == NT_STATUS_INVALID_HANDLE);
    CHECK(GetLastError() == 0x1357u);
    CHECK(NtGdiDDCCISaveCurrentSettings((HANDLE)(ULONG_PTR)0xDEADu) == NT_STATUS_INVALID_HANDLE);
    CHECK(GetLastError() == 0x1357u);

    PhysMon pm;
    memset(&pm, 0, sizeof(pm));
    CHECK(GetPhysicalMonitorsFromHMONITOR(hmon, 1, &pm));
    CHECK(pm.hPhysicalMonitor != NULL);

    CHECK(SetMonitorBrightness(pm.hPhysicalMonitor, 31));
    SetLastError(0x2468u);
    CHECK(NtGdiDDCCISaveCurrentSettings(pm.hPhysicalMonitor) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x2468u);
    CHECK(SetMonitorBrightness(pm.hPhysicalMonitor, 47));

    CHECK(NtGdiDestroyPhysicalMonitor(pm.hPhysicalMonitor) == NT_STATUS_SUCCESS);
    CHECK(NtGdiDDCCISaveCurrentSettings(pm.hPhysicalMonitor) == NT_STATUS_INVALID_HANDLE);
    CHECK(GetLastError() == 0x2468u);
    CHECK(GetPhysicalMonitorsFromHMONITOR(hmon, 1, &pm));
    DWORD lo, value, hi;
    CHECK(GetMonitorBrightness(pm.hPhysicalMonitor, &lo, &value, &hi));
    CHECK(value == 31);
    CHECK(NtGdiDestroyPhysicalMonitor(pm.hPhysicalMonitor) == NT_STATUS_SUCCESS);

    HeapFree(GetProcessHeap(), 0, paths_raw);
    HeapFree(GetProcessHeap(), 0, modes_raw);

    puts("PASS zero_dispconfig");
    return 0;
}
