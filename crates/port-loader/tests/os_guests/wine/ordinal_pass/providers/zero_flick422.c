// Verified Win64 dynamic guest test for dwmapi.dll!DwmpRenderFlick (named + #135)
// and live desktop-root glyph composition via win32u!NtDesktopCaptureBits:
//   - dwmapi!DwmpRenderFlick(UINT32 flick, POINT pt /* packed u64 in rdx */) -> HRESULT
//
// Retail Win64 ABI evidence (static PE inspection):
// - dwmapi.dll (10.0.26100, RVA 0x12bf0): exported by name DwmpRenderFlick and
//   ordinal #135; converts thread DPI awareness context to -3 via user32!#2557,
//   dispatches ALPC 0x40000042, returns DWM_E_COMPOSITIONDISABLED (0x80263001)
//   when composition is disabled.
// - uDWM.dll (10.0.26100.1000, RVA 0xaa0f4, 0x93bd8, 0x93cad..0x93db8, 0xb4503):
//   rejects unsigned flick > 20 with E_INVALIDARG (0x80070057); maps 0..14 ->
//   theme parts 6..20, 15/16/19 -> 21, 17 -> 22, 18 -> 23, 20 -> 24; renders a
//   single replaceable desktop-root glyph (32x32 for DPI < 144, centered on pt
//   then clamped to monitor) opaque for 750 ms, then gone.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS ((NTSTATUS)0x00000000L)

#ifndef S_OK
#define S_OK ((HRESULT)0)
#endif
#ifndef E_INVALIDARG
#define E_INVALIDARG ((HRESULT)0x80070057L)
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif
#ifndef COLOR_DESKTOP
#define COLOR_DESKTOP 1
#endif
#ifndef SM_CXSCREEN
#define SM_CXSCREEN 0
#endif
#ifndef SM_CYSCREEN
#define SM_CYSCREEN 1
#endif
#ifndef MONITOR_DEFAULTTOPRIMARY
#define MONITOR_DEFAULTTOPRIMARY 1u
#endif

#define DXGI_FORMAT_B8G8R8A8_UNORM 87u
#define CAP_W                      64u
#define CAP_H                      64u
#define CAP_BYTES                  (CAP_W * CAP_H * 4u)
#define GLYPH_STD_SZ               32u
#define FLICK_STILL_ALIVE_MS       550u
#define FLICK_EXPIRED_WAIT_MS      900u

_Static_assert(sizeof(POINT) == 8, "POINT must be 8 bytes (packed in rdx on Win64)");
_Static_assert(offsetof(POINT, x) == 0 && offsetof(POINT, y) == 4,
               "POINT must pack x in low 32 bits and y in high 32 bits");

typedef HRESULT  (WINAPI *PFN_DwmpRenderFlick)(UINT32, POINT);
typedef HRESULT  (WINAPI *PFN_DwmIsCompositionEnabled)(BOOL *);
typedef NTSTATUS (WINAPI *PFN_NtDesktopCaptureBits)(
    const uint64_t *, int, int, UINT, UINT, UINT, HANDLE, HANDLE);
typedef DWORD    (WINAPI *PFN_GetSysColor)(int);
typedef int      (WINAPI *PFN_GetSystemMetrics)(int);
typedef HMONITOR (WINAPI *PFN_MonitorFromPoint)(POINT, DWORD);
typedef BOOL     (WINAPI *PFN_GetMonitorInfoW)(HMONITOR, LPMONITORINFO);
typedef UINT     (WINAPI *PFN_GetDpiForSystem)(void);

typedef struct {
    UINT inside_diff;
    UINT outside_diff;
    UINT non_opaque;
} DiffStats;

static int capture_desktop_bgra(
    PFN_NtDesktopCaptureBits pCapture,
    HANDLE ev,
    HANDLE sec,
    int x,
    int y,
    UINT w,
    UINT h,
    uint8_t *out_buf
) {
    size_t bytes = (size_t)w * (size_t)h * 4u;
    void *wview = MapViewOfFile(sec, FILE_MAP_WRITE, 0, 0, bytes);
    if (!wview) return 0;
    memset(wview, 0x5A, bytes);
    if (!UnmapViewOfFile(wview)) return 0;

    if (!ResetEvent(ev)) return 0;
    if (pCapture(NULL, x, y, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, ev, sec) != NT_STATUS_SUCCESS) {
        return 0;
    }
    if (WaitForSingleObject(ev, 5000) != WAIT_OBJECT_0) {
        return 0;
    }

    const void *rview = MapViewOfFile(sec, FILE_MAP_READ, 0, 0, bytes);
    if (!rview) return 0;
    memcpy(out_buf, rview, bytes);
    if (!UnmapViewOfFile(rview)) return 0;
    return 1;
}

static DiffStats measure_diff_rect(
    const uint8_t *buf,
    UINT w,
    UINT h,
    UINT rx0,
    UINT ry0,
    UINT rx1,
    UINT ry1,
    COLORREF desk_cr
) {
    DiffStats st = { 0u, 0u, 0u };
    uint8_t expect_r = (uint8_t)(desk_cr & 0xFFu);
    uint8_t expect_g = (uint8_t)((desk_cr >> 8) & 0xFFu);
    uint8_t expect_b = (uint8_t)((desk_cr >> 16) & 0xFFu);
    for (UINT y = 0; y < h; ++y) {
        for (UINT x = 0; x < w; ++x) {
            size_t off = ((size_t)y * (size_t)w + (size_t)x) * 4u;
            if (buf[off + 3u] != 0xFFu) {
                st.non_opaque++;
            }
            int is_desk =
                buf[off + 0u] == expect_b &&
                buf[off + 1u] == expect_g &&
                buf[off + 2u] == expect_r &&
                buf[off + 3u] == 0xFFu;
            if (!is_desk) {
                if (x >= rx0 && x < rx1 && y >= ry0 && y < ry1) {
                    st.inside_diff++;
                } else {
                    st.outside_diff++;
                }
            }
        }
    }
    return st;
}

static int region_is_clean(const uint8_t *buf, UINT w, UINT h, COLORREF desk_cr) {
    DiffStats st = measure_diff_rect(buf, w, h, 0u, 0u, w, h, desk_cr);
    return st.non_opaque == 0u && st.inside_diff == 0u && st.outside_diff == 0u;
}

static int region_has_glyph(
    const uint8_t *buf,
    UINT w,
    UINT h,
    UINT rx0,
    UINT ry0,
    UINT rx1,
    UINT ry1,
    COLORREF desk_cr,
    UINT sys_dpi
) {
    DiffStats st = measure_diff_rect(buf, w, h, rx0, ry0, rx1, ry1, desk_cr);
    if (st.non_opaque != 0u) {
        return 0;
    }
    if (sys_dpi < 144u) {
        return st.inside_diff > 0u && st.outside_diff == 0u;
    }
    return (st.inside_diff + st.outside_diff) > 0u;
}

int main(void) {
    HMODULE dwm  = LoadLibraryA("dwmapi.dll");
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(dwm != NULL && w32u != NULL && u32 != NULL);
    CHECK(is_port_builtin(dwm) && is_port_builtin(w32u) && is_port_builtin(u32));

    // ------------------------------------------------------------------
    // 1. Named and ordinal #135 export resolution
    // ------------------------------------------------------------------
    PFN_DwmpRenderFlick pRenderByName =
        (PFN_DwmpRenderFlick)(void *)GetProcAddress(dwm, "DwmpRenderFlick");
    PFN_DwmpRenderFlick pRenderByOrd =
        (PFN_DwmpRenderFlick)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(135));
    CHECK(pRenderByName != NULL);
    CHECK(pRenderByOrd != NULL);
    CHECK(pRenderByName == pRenderByOrd);

    BIND(dwm, DwmIsCompositionEnabled, PFN_DwmIsCompositionEnabled);
    BIND(w32u, NtDesktopCaptureBits, PFN_NtDesktopCaptureBits);
    BIND(u32, GetSysColor, PFN_GetSysColor);
    BIND(u32, GetSystemMetrics, PFN_GetSystemMetrics);
    BIND(u32, MonitorFromPoint, PFN_MonitorFromPoint);
    BIND(u32, GetMonitorInfoW, PFN_GetMonitorInfoW);
    BIND(u32, GetDpiForSystem, PFN_GetDpiForSystem);

    BOOL dwm_on = FALSE;
    CHECK(pDwmIsCompositionEnabled(&dwm_on) == S_OK && dwm_on != FALSE);

    int scr_w = pGetSystemMetrics(SM_CXSCREEN);
    int scr_h = pGetSystemMetrics(SM_CYSCREEN);
    CHECK(scr_w >= 480 && scr_h >= 360);

    POINT origin = { 0, 0 };
    HMONITOR hmon = pMonitorFromPoint(origin, MONITOR_DEFAULTTOPRIMARY);
    CHECK(hmon != NULL);
    MONITORINFO mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = sizeof(mi);
    CHECK(pGetMonitorInfoW(hmon, &mi));
    RECT mon = mi.rcMonitor;
    CHECK(mon.right - mon.left >= 480 && mon.bottom - mon.top >= 360);

    UINT sys_dpi = pGetDpiForSystem();
    CHECK(sys_dpi >= 96u);

    COLORREF desk_cr = pGetSysColor(COLOR_DESKTOP) & 0x00FFFFFFu;

    HANDLE cap_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE cap_sec = CreateFileMappingW(
        INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, CAP_BYTES, NULL);
    CHECK(cap_ev != NULL && cap_sec != NULL);

    uint8_t cap_buf[CAP_BYTES];

    // Asymmetric, disjoint points so swapped x/y unpacking is caught immediately.
    POINT pt1   = { mon.left + 160, mon.top + 240 };
    POINT pt2   = { mon.left + 360, mon.top + 140 };
    POINT pt_tl = { mon.left, mon.top };
    POINT pt_br = { mon.right - 1, mon.bottom - 1 };

    // ------------------------------------------------------------------
    // 2. Baseline capture before any flick + unsigned >20 range errors
    // ------------------------------------------------------------------
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        pt1.x - (int)(CAP_W / 2u), pt1.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
    CHECK(region_is_clean(cap_buf, CAP_W, CAP_H, desk_cr));

    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        pt2.x - (int)(CAP_W / 2u), pt2.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
    CHECK(region_is_clean(cap_buf, CAP_W, CAP_H, desk_cr));

    const UINT32 bad_flicks[5] = { 21u, 22u, 255u, 0x80000000u, 0xFFFFFFFFu };
    for (size_t i = 0; i < 5u; ++i) {
        CHECK(pRenderByName(bad_flicks[i], pt1) == E_INVALIDARG);
        CHECK(pRenderByOrd(bad_flicks[i], pt2) == E_INVALIDARG);
    }

    // Rejected flick IDs must not paint anything onto the desktop.
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        pt1.x - (int)(CAP_W / 2u), pt1.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
    CHECK(region_is_clean(cap_buf, CAP_W, CAP_H, desk_cr));

    // ------------------------------------------------------------------
    // 3. Centered desktop-root overlay + non-destructive capture + invalid
    //    calls do not disturb an active flick
    // ------------------------------------------------------------------
    DWORD t_first = GetTickCount();
    CHECK(pRenderByName(0u, pt1) == S_OK);

    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        pt1.x - (int)(CAP_W / 2u), pt1.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
    CHECK(region_has_glyph(
        cap_buf, CAP_W, CAP_H,
        (CAP_W - GLYPH_STD_SZ) / 2u, (CAP_H - GLYPH_STD_SZ) / 2u,
        (CAP_W + GLYPH_STD_SZ) / 2u, (CAP_H + GLYPH_STD_SZ) / 2u,
        desk_cr, sys_dpi));

    // Disjoint region remains pure desktop background.
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        pt2.x - (int)(CAP_W / 2u), pt2.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
    CHECK(region_is_clean(cap_buf, CAP_W, CAP_H, desk_cr));

    // Out-of-range calls while active still fail with E_INVALIDARG and do not
    // erase the live glyph.
    CHECK(pRenderByName(21u, pt2) == E_INVALIDARG);
    CHECK(pRenderByOrd(0xFFFFFFFFu, pt1) == E_INVALIDARG);
    if ((DWORD)(GetTickCount() - t_first) < FLICK_STILL_ALIVE_MS) {
        CHECK(capture_desktop_bgra(
            pNtDesktopCaptureBits, cap_ev, cap_sec,
            pt1.x - (int)(CAP_W / 2u), pt1.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
        if ((DWORD)(GetTickCount() - t_first) < FLICK_STILL_ALIVE_MS) {
            CHECK(region_has_glyph(
                cap_buf, CAP_W, CAP_H,
                (CAP_W - GLYPH_STD_SZ) / 2u, (CAP_H - GLYPH_STD_SZ) / 2u,
                (CAP_W + GLYPH_STD_SZ) / 2u, (CAP_H + GLYPH_STD_SZ) / 2u,
                desk_cr, sys_dpi));
        }
    }

    // ------------------------------------------------------------------
    // 4. Single replaceable glyph: new flick at pt2 immediately removes pt1
    // ------------------------------------------------------------------
    CHECK(pRenderByName(0u, pt1) == S_OK);
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        pt1.x - (int)(CAP_W / 2u), pt1.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
    CHECK(region_has_glyph(
        cap_buf, CAP_W, CAP_H,
        (CAP_W - GLYPH_STD_SZ) / 2u, (CAP_H - GLYPH_STD_SZ) / 2u,
        (CAP_W + GLYPH_STD_SZ) / 2u, (CAP_H + GLYPH_STD_SZ) / 2u,
        desk_cr, sys_dpi));

    // Replace via ordinal #135 at pt2 with flick 14.
    CHECK(pRenderByOrd(14u, pt2) == S_OK);

    // Previous pt1 glyph must be gone immediately.
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        pt1.x - (int)(CAP_W / 2u), pt1.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
    CHECK(region_is_clean(cap_buf, CAP_W, CAP_H, desk_cr));

    // New pt2 glyph must be centered and visible.
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        pt2.x - (int)(CAP_W / 2u), pt2.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
    CHECK(region_has_glyph(
        cap_buf, CAP_W, CAP_H,
        (CAP_W - GLYPH_STD_SZ) / 2u, (CAP_H - GLYPH_STD_SZ) / 2u,
        (CAP_W + GLYPH_STD_SZ) / 2u, (CAP_H + GLYPH_STD_SZ) / 2u,
        desk_cr, sys_dpi));

    // Exercise the upper theme-part bucket IDs (15..20) across valid range.
    const UINT32 upper_flicks[6] = { 15u, 16u, 17u, 18u, 19u, 20u };
    for (size_t i = 0; i < 6u; ++i) {
        CHECK(pRenderByName(upper_flicks[i], pt2) == S_OK);
    }

    // ------------------------------------------------------------------
    // 5. Monitor clamping: top-left and bottom-right corners
    // ------------------------------------------------------------------
    CHECK(pRenderByName(18u, pt_tl) == S_OK);
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        pt2.x - (int)(CAP_W / 2u), pt2.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
    CHECK(region_is_clean(cap_buf, CAP_W, CAP_H, desk_cr));

    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        mon.left, mon.top, CAP_W, CAP_H, cap_buf));
    CHECK(region_has_glyph(
        cap_buf, CAP_W, CAP_H, 0u, 0u, GLYPH_STD_SZ, GLYPH_STD_SZ, desk_cr, sys_dpi));

    CHECK(pRenderByOrd(20u, pt_br) == S_OK);
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        mon.left, mon.top, CAP_W, CAP_H, cap_buf));
    CHECK(region_is_clean(cap_buf, CAP_W, CAP_H, desk_cr));

    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        mon.right - (int)CAP_W, mon.bottom - (int)CAP_H, CAP_W, CAP_H, cap_buf));
    CHECK(region_has_glyph(
        cap_buf, CAP_W, CAP_H,
        CAP_W - GLYPH_STD_SZ, CAP_H - GLYPH_STD_SZ, CAP_W, CAP_H, desk_cr, sys_dpi));

    // ------------------------------------------------------------------
    // 6. Expiry after 750 ms: opaque within window, completely gone after,
    //    and cleanly re-triggerable afterwards
    // ------------------------------------------------------------------
    DWORD t_exp_before = GetTickCount();
    CHECK(pRenderByName(17u, pt1) == S_OK);
    DWORD t_exp_after = GetTickCount();

    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        pt1.x - (int)(CAP_W / 2u), pt1.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
    CHECK(region_has_glyph(
        cap_buf, CAP_W, CAP_H,
        (CAP_W - GLYPH_STD_SZ) / 2u, (CAP_H - GLYPH_STD_SZ) / 2u,
        (CAP_W + GLYPH_STD_SZ) / 2u, (CAP_H + GLYPH_STD_SZ) / 2u,
        desk_cr, sys_dpi));

    Sleep(120u);
    if ((DWORD)(GetTickCount() - t_exp_before) < FLICK_STILL_ALIVE_MS) {
        CHECK(capture_desktop_bgra(
            pNtDesktopCaptureBits, cap_ev, cap_sec,
            pt1.x - (int)(CAP_W / 2u), pt1.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
        if ((DWORD)(GetTickCount() - t_exp_before) < FLICK_STILL_ALIVE_MS) {
            CHECK(region_has_glyph(
                cap_buf, CAP_W, CAP_H,
                (CAP_W - GLYPH_STD_SZ) / 2u, (CAP_H - GLYPH_STD_SZ) / 2u,
                (CAP_W + GLYPH_STD_SZ) / 2u, (CAP_H + GLYPH_STD_SZ) / 2u,
                desk_cr, sys_dpi));
        }
    }

    while ((DWORD)(GetTickCount() - t_exp_after) < FLICK_EXPIRED_WAIT_MS) {
        Sleep(50u);
    }

    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        pt1.x - (int)(CAP_W / 2u), pt1.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
    CHECK(region_is_clean(cap_buf, CAP_W, CAP_H, desk_cr));

    // Re-trigger after expiry works cleanly.
    CHECK(pRenderByOrd(0u, pt2) == S_OK);
    CHECK(capture_desktop_bgra(
        pNtDesktopCaptureBits, cap_ev, cap_sec,
        pt2.x - (int)(CAP_W / 2u), pt2.y - (int)(CAP_H / 2u), CAP_W, CAP_H, cap_buf));
    CHECK(region_has_glyph(
        cap_buf, CAP_W, CAP_H,
        (CAP_W - GLYPH_STD_SZ) / 2u, (CAP_H - GLYPH_STD_SZ) / 2u,
        (CAP_W + GLYPH_STD_SZ) / 2u, (CAP_H + GLYPH_STD_SZ) / 2u,
        desk_cr, sys_dpi));

    CHECK(CloseHandle(cap_sec));
    CHECK(CloseHandle(cap_ev));

    puts("PASS zero_flick422");
    return 0;
}
