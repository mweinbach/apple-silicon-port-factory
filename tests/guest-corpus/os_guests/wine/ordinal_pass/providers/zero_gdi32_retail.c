// Dynamic Win64 guest test for retail-verified gdi32.dll ordinal-only
// uniqueness query exports (#1004, #1015, #1016).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define BIND(mod, name, type)                                   \
    type p##name = (type)(void *)GetProcAddress((mod), #name);  \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;
#define NT_STATUS_SUCCESS           ((NTSTATUS)0x00000000L)
#define NT_STATUS_INVALID_PARAMETER ((NTSTATUS)0xC000000DL)

#define ERR_INVALID_PARAM           87L
#define ERR_BAD_CONFIG              1610L

#define QDC_ONLY_ACTIVE_PATHS       0x00000002u
#define SDC_TOPOLOGY_INTERNAL       0x00000001u
#define SDC_USE_SUPPLIED            0x00000020u
#define SDC_VALIDATE                0x00000040u
#define SDC_APPLY                   0x00000080u
#define SDC_SAVE_TO_DATABASE        0x00000200u

#define DC_SET_TARGET_PERSISTENCE   5u
#define DC_PATH_INFO_SIZE           72u
#define DC_MODE_INFO_SIZE           64u
#define DC_PERSIST_PKT_SIZE         24u

typedef DWORD    (WINAPI *UniqQueryFn)(void);
typedef LONG     (WINAPI *GetDispCfgSizesFn)(UINT32, UINT32 *, UINT32 *);
typedef LONG     (WINAPI *QueryDispCfgFn)(UINT32, UINT32 *, void *, UINT32 *, void *, UINT32 *);
typedef LONG     (WINAPI *SetDispCfgFn)(UINT32, const void *, UINT32, const void *, UINT32);
typedef LONG     (WINAPI *DispCfgSetInfoFn)(const void *);
typedef HMONITOR (WINAPI *MonFromPtFn)(POINT, DWORD);
typedef BOOL     (WINAPI *GetMonInfoWFn)(HMONITOR, LPMONITORINFO);
typedef BOOL     (WINAPI *SetShellWinFn)(HWND);
typedef BOOL     (WINAPI *EnumDispSettingsWFn)(LPCWSTR, DWORD, DEVMODEW *);
typedef ATOM     (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL     (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *CreateWinExWFn)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT  (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef NTSTATUS (WINAPI *SetWorkAreaFn)(HMONITOR, const RECT *);

static DefWinProcWFn g_def_wnd_proc;

static LRESULT CALLBACK retail_test_wndproc(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
    return g_def_wnd_proc(hwnd, msg, w, l);
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

int main(void) {
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    HMODULE usr = LoadLibraryA("user32.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    CHECK(gdi != NULL && usr != NULL && w32u != NULL);

    // 1. Ordinal-only visibility: #1004, #1015, #1016 must resolve by ordinal and never by name.
    UniqQueryFn pAdapterUniq = (UniqQueryFn)(void *)GetProcAddress(gdi, MAKEINTRESOURCEA(1004));
    UniqQueryFn pDisplayChangeUniq = (UniqQueryFn)(void *)GetProcAddress(gdi, MAKEINTRESOURCEA(1015));
    UniqQueryFn pMonitorUniq = (UniqQueryFn)(void *)GetProcAddress(gdi, MAKEINTRESOURCEA(1016));
    CHECK(pAdapterUniq != NULL && pDisplayChangeUniq != NULL && pMonitorUniq != NULL);
    CHECK(pAdapterUniq != pDisplayChangeUniq);
    CHECK(pAdapterUniq != pMonitorUniq);
    CHECK(pDisplayChangeUniq != pMonitorUniq);

    CHECK(GetProcAddress(gdi, "DrvQueryAdapterPopulationUniqueness") == NULL);
    CHECK(GetProcAddress(gdi, "DrvQueryPrivateDisplayChangeUniqueness") == NULL);
    CHECK(GetProcAddress(gdi, "DrvQueryMonitorUniqueness") == NULL);
    CHECK(GetProcAddress(gdi, "#1004") == NULL);
    CHECK(GetProcAddress(gdi, "#1015") == NULL);
    CHECK(GetProcAddress(gdi, "#1016") == NULL);

    BIND(gdi, GdiEntry13, UniqQueryFn);
    BIND(usr, GetDisplayConfigBufferSizes, GetDispCfgSizesFn);
    BIND(usr, QueryDisplayConfig, QueryDispCfgFn);
    BIND(usr, SetDisplayConfig, SetDispCfgFn);
    BIND(usr, DisplayConfigSetDeviceInfo, DispCfgSetInfoFn);
    BIND(usr, MonitorFromPoint, MonFromPtFn);
    BIND(usr, GetMonitorInfoW, GetMonInfoWFn);
    BIND(usr, SetShellWindow, SetShellWinFn);
    BIND(usr, EnumDisplaySettingsW, EnumDispSettingsWFn);
    BIND(usr, RegisterClassExW, RegClassExWFn);
    BIND(usr, UnregisterClassW, UnregClassWFn);
    BIND(usr, CreateWindowExW, CreateWinExWFn);
    BIND(usr, DestroyWindow, DestroyWinFn);
    BIND(usr, DefWindowProcW, DefWinProcWFn);
    BIND(w32u, NtUserSetMonitorWorkArea, SetWorkAreaFn);
    g_def_wnd_proc = pDefWindowProcW;

    // 2. Baseline non-zero stamps, idempotence across polling, and LastError preservation.
    SetLastError(0x13572468u);
    DWORD a0 = pAdapterUniq();
    DWORD d0 = pDisplayChangeUniq();
    DWORD m0 = pMonitorUniq();
    DWORD g0 = pGdiEntry13();
    CHECK(a0 != 0 && d0 != 0 && m0 != 0 && g0 != 0);
    CHECK(pAdapterUniq() == a0);
    CHECK(pDisplayChangeUniq() == d0);
    CHECK(pMonitorUniq() == m0);
    CHECK(pGdiEntry13() == g0);
    CHECK(GetLastError() == 0x13572468u);

    // 3. Work-area mutation via NtUserSetMonitorWorkArea:
    //    invalid rect must not bump any stamp; valid unaligned rect must bump #1016 only.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = retail_test_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroGdi32RetailShellWnd";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND shell_hwnd = pCreateWindowExW(
        0, wc.lpszClassName, L"RetailShell", WS_POPUP,
        0, 0, 120, 80, NULL, NULL, hinst, NULL);
    CHECK(shell_hwnd != NULL);
    CHECK(pSetShellWindow(shell_hwnd));

    POINT origin = { 0, 0 };
    HMONITOR hmon = pMonitorFromPoint(origin, MONITOR_DEFAULTTOPRIMARY);
    CHECK(hmon != NULL);

    MONITORINFO mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = sizeof(mi);
    CHECK(pGetMonitorInfoW(hmon, &mi));
    RECT initial_work = mi.rcWork;
    CHECK(initial_work.right > initial_work.left && initial_work.bottom - initial_work.top > 16);

    // Negative: inverted work rect fails and leaves all three uniqueness stamps untouched.
    RECT invalid_work = { 100, 100, 50, 200 };
    CHECK(pNtUserSetMonitorWorkArea(hmon, &invalid_work) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pAdapterUniq() == a0);
    CHECK(pDisplayChangeUniq() == d0);
    CHECK(pMonitorUniq() == m0);

    // Positive: unaligned valid work-area update bumps #1016 only.
    RECT proposed_work = initial_work;
    proposed_work.bottom -= 8;
    unsigned char rc_raw[sizeof(RECT) + 2];
    memset(rc_raw, 0xA5, sizeof(rc_raw));
    memcpy(rc_raw + 1, &proposed_work, sizeof(proposed_work));
    const RECT *unaligned_rc = (const RECT *)(const void *)(rc_raw + 1);

    CHECK(pNtUserSetMonitorWorkArea(hmon, unaligned_rc) == NT_STATUS_SUCCESS);
    CHECK(rc_raw[0] == 0xA5 && rc_raw[sizeof(RECT) + 1] == 0xA5);
    CHECK(pGetMonitorInfoW(hmon, &mi) && memcmp(&mi.rcWork, &proposed_work, sizeof(RECT)) == 0);

    SetLastError(0x24681357u);
    DWORD m1 = pMonitorUniq();
    CHECK(m1 != 0 && m1 != m0);
    CHECK(pMonitorUniq() == m1);
    CHECK(pDisplayChangeUniq() == d0);
    CHECK(pAdapterUniq() == a0);
    CHECK(GetLastError() == 0x24681357u);

    // Restore original work area -> #1016 advances again while #1015 and #1004 remain unchanged.
    CHECK(pNtUserSetMonitorWorkArea(hmon, &initial_work) == NT_STATUS_SUCCESS);
    DWORD m2 = pMonitorUniq();
    CHECK(m2 != 0 && m2 != m1);
    CHECK(pDisplayChangeUniq() == d0);
    CHECK(pAdapterUniq() == a0);

    CHECK(pDestroyWindow(shell_hwnd));
    CHECK(pUnregisterClassW(wc.lpszClassName, hinst));

    // 4. Guest CCD SetDisplayConfig & DisplayConfigSetDeviceInfo checks.
    UINT32 np = 0, nm = 0;
    CHECK(pGetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &np, &nm) == 0);
    CHECK(np >= 1 && nm == np * 2);

    size_t paths_bytes = (size_t)np * DC_PATH_INFO_SIZE;
    size_t modes_bytes = (size_t)nm * DC_MODE_INFO_SIZE;
    unsigned char *paths_raw = (unsigned char *)HeapAlloc(GetProcessHeap(), 0, paths_bytes + 2);
    unsigned char *modes_raw = (unsigned char *)HeapAlloc(GetProcessHeap(), 0, modes_bytes + 2);
    CHECK(paths_raw != NULL && modes_raw != NULL);
    memset(paths_raw, 0x31, paths_bytes + 2);
    memset(modes_raw, 0x52, modes_bytes + 2);
    unsigned char *paths = paths_raw + 1; // unaligned
    unsigned char *modes = modes_raw + 1; // unaligned

    CHECK(pQueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &np, paths, &nm, modes, NULL) == 0);
    uint64_t luid = rd_u64(paths, 0);
    uint32_t orig_w = rd_u32(modes, 16);
    uint32_t orig_h = rd_u32(modes, 20);
    CHECK(luid != 0 && orig_w > 0 && orig_h > 0);

    // Negative: invalid SetDisplayConfig call must not bump any uniqueness stamp.
    CHECK(pSetDisplayConfig(0, NULL, 0, NULL, SDC_APPLY | SDC_USE_SUPPLIED) == ERR_INVALID_PARAM);
    CHECK(pAdapterUniq() == a0);
    CHECK(pDisplayChangeUniq() == d0);
    CHECK(pMonitorUniq() == m2);

    DWORD d_cur = d0;
    DWORD m_cur = m2;

    // Positive + negative mode switch when single-monitor alternate mode is available.
    uint32_t alt_w = 0, alt_h = 0;
    for (DWORD idx = 0; idx < 256; ++idx) {
        DEVMODEW dm;
        memset(&dm, 0, sizeof(dm));
        dm.dmSize = sizeof(dm);
        if (!pEnumDisplaySettingsW(NULL, idx, &dm)) {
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
        wr_u32(paths, 32, 0xFFFFFFFFu);
        wr_u32(paths, 48, 0);
        wr_u32(paths, 52, 0);
        wr_u32(modes, 16, alt_w);
        wr_u32(modes, 20, alt_h);

        // Negative: validate-only must leave all counters unchanged.
        CHECK(pSetDisplayConfig(np, paths, 1, modes, SDC_VALIDATE | SDC_USE_SUPPLIED) == 0);
        CHECK(pAdapterUniq() == a0);
        CHECK(pDisplayChangeUniq() == d_cur);
        CHECK(pMonitorUniq() == m_cur);

        // Positive: apply alternate resolution -> both #1015 and #1016 advance; #1004 unchanged.
        CHECK(pSetDisplayConfig(np, paths, 1, modes, SDC_APPLY | SDC_USE_SUPPLIED) == 0);
        DWORD d_next = pDisplayChangeUniq();
        DWORD m_next = pMonitorUniq();
        CHECK(d_next != 0 && d_next != d_cur);
        CHECK(m_next != 0 && m_next != m_cur);
        CHECK(pAdapterUniq() == a0);
        d_cur = d_next;
        m_cur = m_next;

        // Negative: unsupported mode fails atomically with ERROR_BAD_CONFIGURATION; stamps unchanged.
        wr_u32(modes, 16, 1291);
        CHECK(pSetDisplayConfig(
                  np, paths, 1, modes,
                  SDC_APPLY | SDC_USE_SUPPLIED | SDC_SAVE_TO_DATABASE) == ERR_BAD_CONFIG);
        CHECK(pAdapterUniq() == a0);
        CHECK(pDisplayChangeUniq() == d_cur);
        CHECK(pMonitorUniq() == m_cur);

        // Restore database topology -> #1015 and #1016 advance cleanly.
        CHECK(pSetDisplayConfig(0, NULL, 0, NULL, SDC_TOPOLOGY_INTERNAL | SDC_APPLY) == 0);
        d_next = pDisplayChangeUniq();
        m_next = pMonitorUniq();
        CHECK(d_next != 0 && d_next != d_cur);
        CHECK(m_next != 0 && m_next != m_cur);
        CHECK(pAdapterUniq() == a0);
        d_cur = d_next;
        m_cur = m_next;
    }

    // 5. Target boot persistence toggle via DisplayConfigSetDeviceInfo (works for any monitor count):
    //    invalid flags leave #1015 unchanged; valid toggle bumps #1015 only.
    unsigned char pkt_raw[DC_PERSIST_PKT_SIZE + 2];
    memset(pkt_raw, 0xAA, sizeof(pkt_raw));
    unsigned char *pkt = pkt_raw + 1; // unaligned
    wr_u32(pkt, 0, DC_SET_TARGET_PERSISTENCE);
    wr_u32(pkt, 4, DC_PERSIST_PKT_SIZE);
    wr_u64(pkt, 8, luid);
    wr_u32(pkt, 16, 0);

    // Negative: reserved bit set in persistence value -> ERROR_INVALID_PARAMETER, no bump.
    wr_u32(pkt, 20, 2);
    CHECK(pDisplayConfigSetDeviceInfo(pkt) == ERR_INVALID_PARAM);
    CHECK(pAdapterUniq() == a0);
    CHECK(pDisplayChangeUniq() == d_cur);
    CHECK(pMonitorUniq() == m_cur);

    // Positive: enable boot persistence -> #1015 advances, #1016 and #1004 unchanged.
    wr_u32(pkt, 20, 1);
    CHECK(pDisplayConfigSetDeviceInfo(pkt) == 0);
    SetLastError(0x55AA33CCu);
    DWORD d_pers = pDisplayChangeUniq();
    CHECK(d_pers != 0 && d_pers != d_cur);
    CHECK(pDisplayChangeUniq() == d_pers);
    CHECK(pMonitorUniq() == m_cur);
    CHECK(pAdapterUniq() == a0);
    CHECK(GetLastError() == 0x55AA33CCu);

    // Restore boot persistence -> #1015 advances again, state restored cleanly.
    wr_u32(pkt, 20, 0);
    CHECK(pDisplayConfigSetDeviceInfo(pkt) == 0);
    DWORD d_restored = pDisplayChangeUniq();
    CHECK(d_restored != 0 && d_restored != d_pers);
    CHECK(pMonitorUniq() == m_cur);
    CHECK(pAdapterUniq() == a0);

    CHECK(paths_raw[0] == 0x31 && paths_raw[paths_bytes + 1] == 0x31);
    CHECK(modes_raw[0] == 0x52 && modes_raw[modes_bytes + 1] == 0x52);
    CHECK(pkt_raw[0] == 0xAA && pkt_raw[DC_PERSIST_PKT_SIZE + 1] == 0xAA);

    HeapFree(GetProcessHeap(), 0, paths_raw);
    HeapFree(GetProcessHeap(), 0, modes_raw);
    CHECK(FreeLibrary(w32u));
    CHECK(FreeLibrary(usr));
    CHECK(FreeLibrary(gdi));

    puts("PASS zero_gdi32_retail");
    return 0;
}
