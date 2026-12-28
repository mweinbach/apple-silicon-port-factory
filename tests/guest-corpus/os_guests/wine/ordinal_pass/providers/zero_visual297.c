// Verified Win64 dynamic guest test for pointer contact visualization control
// (win32u/visual297.rs + user32 #2539) across guest PrintWindow and
// NtDesktopCaptureBits render paths:
//   - win32u!NtUserHidePointerContactVisualization
//   - user32!#2539 (-noname HidePointerContactVisualization)
//
// Retail Win64/x86 evidence:
// - Windows 10 10.0.19041 (x86 0x15511e / x64 0x1fd220), Windows 11 10.0.22000
//   (0x15def0) & 10.0.26100.863 (0x23b940) win32kfull.sys + win32kfull.pdb,
//   and win32kbase.sys!CTouchProcessor::{SetPointerVisualization, FindNodeById,
//   GetPointerVisualization} (0x16aed0, 0x20e984, 0xc9190):
//   - 1-arg (UINT32 pointerId) -> BOOL.
//   - pointerId < 2 || pointerId > 0xFFFF -> FALSE + ERROR_INVALID_PARAMETER (87).
//   - Valid range with no active pointer node -> FALSE preserving LastError.
//   - Active pointer node -> clears fShowVisualization (bit 8), sets
//     fHideVisualization (bit 10), returns TRUE preserving LastError, hiding
//     contact visualization across subsequent PrintWindow / NtDesktopCaptureBits
//     snapshots and POINTER_FLAG_UPDATE moves until lift/retire.
// - Retail user32.dll + user32.pdb (10.0.10240 0x33e30, 10.0.26100.712 0x73bf0,
//   10.0.28000 0x74e90): ordinal #2539 is strictly -noname with zero reuse and
//   forwards directly to win32u!NtUserHidePointerContactVisualization.
// - Audited exclusion: NtUserEnableSoftwareCursorForScreenCapture / user32!#2606
//   strictly gates on IsProcessDwm(PsGetCurrentProcess()) (dwm.exe only) in all
//   inspected retail builds (19041/22000/26100) and is intentionally withheld.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef PM_REMOVE
#define PM_REMOVE 0x0001u
#endif
#ifndef BLACKNESS
#define BLACKNESS 0x00000042u
#endif
#ifndef S_OK
#define S_OK ((HRESULT)0)
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif

#define VIS_PT_TOUCH           2u
#define VIS_PT_PEN             3u
#define VIS_FEEDBACK_DEFAULT   1u
#define VIS_FEEDBACK_NONE      3u
#define VIS_TOUCH_INFO_SIZE    144u
#define VIS_PTI_SIZE           152u

#define VIS_PF_INRANGE         0x00000002u
#define VIS_PF_INCONTACT       0x00000004u
#define VIS_PF_DOWN            0x00010000u
#define VIS_PF_UPDATE          0x00020000u
#define VIS_PF_UP              0x00040000u

#define VIS_WM_PAINT           0x000Fu
#define VIS_WM_POINTERUPDATE   0x0245u
#define VIS_WM_POINTERDOWN     0x0246u
#define VIS_WM_POINTERUP       0x0247u

#define VIS_PW_CLIENTONLY      0x00000001u
#define VIS_DWMSC_ALL          0x0000001Fu
#define VIS_FEEDBACK_TOUCH_VIS 1u
#define VIS_DXGI_BGRA8_UNORM   87u
#define VIS_STATUS_SUCCESS     ((LONG)0x00000000L)
#define VIS_DEFAULT_LUID       0xFFFFFFFE00000000ULL

typedef BOOL    (WINAPI *PFN_HidePointerVis)(UINT32);
typedef BOOL    (WINAPI *PFN_InitTouchInjection)(UINT32, DWORD);
typedef BOOL    (WINAPI *PFN_InjectTouchInput)(UINT32, const void *);
typedef HANDLE  (WINAPI *PFN_CreateSyntheticPointerDevice)(UINT32, UINT32, DWORD);
typedef VOID    (WINAPI *PFN_DestroySyntheticPointerDevice)(HANDLE);
typedef BOOL    (WINAPI *PFN_InjectSyntheticPointerInput)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_SetWindowFeedbackSetting)(HWND, DWORD, DWORD, UINT32, const void *);
typedef BOOL    (WINAPI *PFN_PrintWindow)(HWND, HDC, UINT);
typedef HRESULT (WINAPI *PFN_DwmShowContact)(DWORD, DWORD);
typedef LONG    (WINAPI *PFN_NtDesktopCaptureBits)(
    const uint64_t *, int, int, UINT, UINT, UINT, HANDLE, HANDLE);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef HDC     (WINAPI *PFN_GetWindowDC)(HWND);
typedef int     (WINAPI *PFN_ReleaseDC)(HWND, HDC);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(MSG *, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef HDC     (WINAPI *PFN_BeginPaint)(HWND, PAINTSTRUCT *);
typedef BOOL    (WINAPI *PFN_EndPaint)(HWND, const PAINTSTRUCT *);

typedef HDC     (WINAPI *PFN_CreateCompatibleDC)(HDC);
typedef BOOL    (WINAPI *PFN_DeleteDC)(HDC);
typedef HBITMAP (WINAPI *PFN_CreateDIBSection)(HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef HGDIOBJ (WINAPI *PFN_SelectObject)(HDC, HGDIOBJ);
typedef BOOL    (WINAPI *PFN_DeleteObject)(HGDIOBJ);
typedef BOOL    (WINAPI *PFN_PatBlt)(HDC, int, int, int, int, DWORD);
typedef COLORREF (WINAPI *PFN_GetPixel)(HDC, int, int);

static PFN_DefWindowProcW g_def_wndproc = NULL;
static PFN_BeginPaint g_begin_paint = NULL;
static PFN_EndPaint g_end_paint = NULL;
static PFN_PatBlt g_pat_blt = NULL;
static PFN_DestroyWindow g_destroy_window = NULL;
static volatile LONG g_destroy_on_paint = 0;

static LRESULT CALLBACK visual_black_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == VIS_WM_PAINT) {
        if (InterlockedExchange(&g_destroy_on_paint, 0) != 0) {
            g_destroy_window(hwnd);
            return 0;
        }
        PAINTSTRUCT ps;
        HDC dc = g_begin_paint(hwnd, &ps);
        if (dc != NULL) {
            g_pat_blt(dc, 0, 0, 256, 256, BLACKNESS);
            g_end_paint(hwnd, &ps);
        }
        return 0;
    }
    return g_def_wndproc(hwnd, msg, wp, lp);
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_i32(unsigned char *p, size_t off, int32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void build_touch_info(
    unsigned char out[VIS_TOUCH_INFO_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags
) {
    memset(out, 0, VIS_TOUCH_INFO_SIZE);
    wr_u32(out, 0, VIS_PT_TOUCH);
    wr_u32(out, 4, id);
    wr_u32(out, 12, flags);
    wr_i32(out, 32, x);
    wr_i32(out, 36, y);
    wr_u32(out, 100, 1u); // TOUCH_MASK_CONTACTAREA
    wr_i32(out, 104, x - 2);
    wr_i32(out, 108, y - 2);
    wr_i32(out, 112, x + 2);
    wr_i32(out, 116, y + 2);
}

static void build_touch_pti(
    unsigned char out[VIS_PTI_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags
) {
    memset(out, 0, VIS_PTI_SIZE);
    wr_u32(out, 0, VIS_PT_TOUCH);
    build_touch_info(out + 8, id, x, y, flags);
}

static void build_pen_pti(
    unsigned char out[VIS_PTI_SIZE],
    uint32_t id,
    int32_t x,
    int32_t y,
    uint32_t flags,
    uint32_t pen_flags,
    uint32_t pressure
) {
    memset(out, 0, VIS_PTI_SIZE);
    wr_u32(out, 0, VIS_PT_PEN);
    wr_u32(out, 8, VIS_PT_PEN);
    wr_u32(out, 12, id);
    wr_u32(out, 20, flags);
    wr_i32(out, 40, x);
    wr_i32(out, 44, y);
    wr_u32(out, 104, pen_flags);
    wr_u32(out, 108, 1u); // PEN_MASK_PRESSURE
    wr_u32(out, 112, pressure);
}

static BOOL paint_window_black(
    PFN_GetWindowDC pGetWindowDC,
    PFN_ReleaseDC pReleaseDC,
    PFN_PatBlt pPatBlt,
    HWND hwnd,
    int w,
    int h
) {
    HDC wdc = pGetWindowDC(hwnd);
    if (!wdc) return FALSE;
    BOOL painted = pPatBlt(wdc, 0, 0, w, h, BLACKNESS);
    return pReleaseDC(hwnd, wdc) == 1 && painted;
}

static int bgra_nonzero(const uint8_t *buf, int stride_px, int x, int y) {
    size_t off = ((size_t)y * (size_t)stride_px + (size_t)x) * 4u;
    return (buf[off] != 0u) || (buf[off + 1u] != 0u) || (buf[off + 2u] != 0u);
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32 = LoadLibraryA("user32.dll");
    HMODULE g32 = LoadLibraryA("gdi32.dll");
    HMODULE dwm = LoadLibraryA("dwmapi.dll");
    CHECK(w32u != NULL && u32 != NULL && g32 != NULL && dwm != NULL);

    BIND(w32u, NtUserHidePointerContactVisualization, PFN_HidePointerVis);
    BIND(w32u, NtDesktopCaptureBits, PFN_NtDesktopCaptureBits);
    BIND_ORD(u32, 2539, pHideOrd2539, PFN_HidePointerVis);
    // Ordinal #2539 is strictly -noname in retail user32.dll.
    CHECK(GetProcAddress(u32, "HidePointerContactVisualization") == NULL);

    BIND(u32, InitializeTouchInjection, PFN_InitTouchInjection);
    BIND(u32, InjectTouchInput, PFN_InjectTouchInput);
    BIND(u32, CreateSyntheticPointerDevice, PFN_CreateSyntheticPointerDevice);
    BIND(u32, DestroySyntheticPointerDevice, PFN_DestroySyntheticPointerDevice);
    BIND(u32, InjectSyntheticPointerInput, PFN_InjectSyntheticPointerInput);
    BIND(w32u, NtUserSetWindowFeedbackSetting, PFN_SetWindowFeedbackSetting);
    BIND(u32, PrintWindow, PFN_PrintWindow);
    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, GetWindowDC, PFN_GetWindowDC);
    BIND(u32, ReleaseDC, PFN_ReleaseDC);
    BIND(u32, PeekMessageW, PFN_PeekMessageW);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, BeginPaint, PFN_BeginPaint);
    BIND(u32, EndPaint, PFN_EndPaint);

    BIND(g32, CreateCompatibleDC, PFN_CreateCompatibleDC);
    BIND(g32, DeleteDC, PFN_DeleteDC);
    BIND(g32, CreateDIBSection, PFN_CreateDIBSection);
    BIND(g32, SelectObject, PFN_SelectObject);
    BIND(g32, DeleteObject, PFN_DeleteObject);
    BIND(g32, PatBlt, PFN_PatBlt);
    BIND(g32, GetPixel, PFN_GetPixel);

    BIND(dwm, DwmShowContact, PFN_DwmShowContact);

    g_def_wndproc = pDefWindowProcW;
    g_begin_paint = pBeginPaint;
    g_end_paint = pEndPaint;
    g_pat_blt = pPatBlt;
    g_destroy_window = pDestroyWindow;

    // =========================================================================
    // 1. Exact retail range validation and absent-contact LastError contract.
    // =========================================================================
    {
        const UINT32 bad_ids[] = { 0u, 1u, 0x10000u, 0x10001u, 0x7FFFFFFFu, 0xFFFFFFFFu };
        for (size_t i = 0; i < sizeof(bad_ids) / sizeof(bad_ids[0]); ++i) {
            SetLastError(0x11112539u);
            CHECK(!pNtUserHidePointerContactVisualization(bad_ids[i]));
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

            SetLastError(0x22222539u);
            CHECK(!pHideOrd2539(bad_ids[i]));
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        }

        const UINT32 absent_ids[] = { 2u, 3u, 42u, 0x7FFFu, 0xFFFFu };
        for (size_t i = 0; i < sizeof(absent_ids) / sizeof(absent_ids[0]); ++i) {
            SetLastError(0xCAFE2539u);
            CHECK(!pNtUserHidePointerContactVisualization(absent_ids[i]));
            CHECK(GetLastError() == 0xCAFE2539u);

            SetLastError(0xBEEF2539u);
            CHECK(!pHideOrd2539(absent_ids[i]));
            CHECK(GetLastError() == 0xBEEF2539u);
        }
    }

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = visual_black_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroVisual297Class";
    CHECK(pRegisterClassExW(&wc) != 0);

    HDC dc = pCreateCompatibleDC(NULL);
    BITMAPINFO bmi;
    memset(&bmi, 0, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biWidth = 140;
    bmi.bmiHeader.biHeight = -100;
    void *bits = NULL;
    HBITMAP dib = pCreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &bits, NULL, 0);
    CHECK(dc != NULL && dib != NULL && bits != NULL);
    HGDIOBJ old_bm = pSelectObject(dc, dib);

    // =========================================================================
    // 2. PrintWindow producer with TOUCH_FEEDBACK_DEFAULT (multi-contact):
    //    verify ring renders, hiding pid1 preserves sibling pid2 and persists
    //    across POINTER_FLAG_UPDATE, hiding pid2 via #2539 hides both, and
    //    POINTER_FLAG_UP retires both nodes.
    // =========================================================================
    {
        HWND win = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
            40, 40, 140, 100, NULL, NULL, wc.hInstance, NULL);
        CHECK(win != NULL);
        CHECK(paint_window_black(pGetWindowDC, pReleaseDC, pPatBlt, win, 140, 100));

        CHECK(pInitializeTouchInjection(2u, VIS_FEEDBACK_DEFAULT));

        // Odd-aligned (+1) 2-contact POINTER_TOUCH_INFO array.
        unsigned char raw_pair[VIS_TOUCH_INFO_SIZE * 2u + 4u];
        memset(raw_pair, 0xA5, sizeof(raw_pair));
        build_touch_info(raw_pair + 1u, 0u, 75, 75, VIS_PF_INRANGE | VIS_PF_INCONTACT | VIS_PF_DOWN);
        build_touch_info(raw_pair + 1u + VIS_TOUCH_INFO_SIZE, 1u, 130, 95,
                         VIS_PF_INRANGE | VIS_PF_INCONTACT | VIS_PF_DOWN);
        CHECK(pInjectTouchInput(2u, raw_pair + 1u));

        MSG msg1, msg2;
        memset(&msg1, 0, sizeof(msg1));
        memset(&msg2, 0, sizeof(msg2));
        CHECK(pPeekMessageW(&msg1, win, VIS_WM_POINTERDOWN, VIS_WM_POINTERDOWN, PM_REMOVE));
        CHECK(pPeekMessageW(&msg2, win, VIS_WM_POINTERDOWN, VIS_WM_POINTERDOWN, PM_REMOVE));
        UINT32 pid1 = (UINT32)(msg1.wParam & 0xFFFFu);
        UINT32 pid2 = (UINT32)(msg2.wParam & 0xFFFFu);
        CHECK(pid1 >= 2u && pid2 >= 2u && pid1 != pid2);

        // Both contacts render visible rings in PrintWindow (client (35,35) and (90,55)).
        memset(bits, 0, 140u * 100u * 4u);
        CHECK(pPrintWindow(win, dc, VIS_PW_CLIENTONLY));
        CHECK(pGetPixel(dc, 35, 35) != 0);
        CHECK(pGetPixel(dc, 90, 55) != 0);
        CHECK(pGetPixel(dc, 5, 5) == 0);

        // Hide pid1 via win32u!NtUserHidePointerContactVisualization -> TRUE preserving LastError.
        SetLastError(0x51512539u);
        CHECK(pNtUserHidePointerContactVisualization(pid1));
        CHECK(GetLastError() == 0x51512539u);
        // Repeat hide on active pid1 -> TRUE preserving LastError.
        CHECK(pNtUserHidePointerContactVisualization(pid1));
        CHECK(GetLastError() == 0x51512539u);

        memset(bits, 0, 140u * 100u * 4u);
        CHECK(pPrintWindow(win, dc, VIS_PW_CLIENTONLY));
        CHECK(pGetPixel(dc, 35, 35) == 0);
        CHECK(pGetPixel(dc, 90, 55) != 0);

        // Subsequent UPDATE moving pid1 to screen (100, 75) -> client (60, 35) stays hidden.
        build_touch_info(raw_pair + 1u, 0u, 100, 75, VIS_PF_INRANGE | VIS_PF_INCONTACT | VIS_PF_UPDATE);
        build_touch_info(raw_pair + 1u + VIS_TOUCH_INFO_SIZE, 1u, 130, 95,
                         VIS_PF_INRANGE | VIS_PF_INCONTACT | VIS_PF_UPDATE);
        CHECK(pInjectTouchInput(2u, raw_pair + 1u));
        memset(bits, 0, 140u * 100u * 4u);
        CHECK(pPrintWindow(win, dc, VIS_PW_CLIENTONLY));
        CHECK(pGetPixel(dc, 35, 35) == 0);
        CHECK(pGetPixel(dc, 60, 35) == 0);
        CHECK(pGetPixel(dc, 90, 55) != 0);

        // Hide pid2 via user32!#2539 -> both rings now gone.
        SetLastError(0x62622539u);
        CHECK(pHideOrd2539(pid2));
        CHECK(GetLastError() == 0x62622539u);
        memset(bits, 0, 140u * 100u * 4u);
        CHECK(pPrintWindow(win, dc, VIS_PW_CLIENTONLY));
        CHECK(pGetPixel(dc, 60, 35) == 0);
        CHECK(pGetPixel(dc, 90, 55) == 0);

        // Lift both contacts -> active nodes retired, hide returns FALSE preserving LastError.
        build_touch_info(raw_pair + 1u, 0u, 100, 75, VIS_PF_UP);
        build_touch_info(raw_pair + 1u + VIS_TOUCH_INFO_SIZE, 1u, 130, 95, VIS_PF_UP);
        CHECK(pInjectTouchInput(2u, raw_pair + 1u));
        SetLastError(0x73732539u);
        CHECK(!pNtUserHidePointerContactVisualization(pid1));
        CHECK(!pHideOrd2539(pid2));
        CHECK(GetLastError() == 0x73732539u);

        CHECK(pDestroyWindow(win));
    }

    // =========================================================================
    // 3. NtDesktopCaptureBits producer with TOUCH_FEEDBACK_DEFAULT + odd LUID:
    //    verify contact ring appears in captured BGRA section and vanishes after
    //    user32!#2539.
    // =========================================================================
    {
        HWND win = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
            60, 60, 100, 80, NULL, NULL, wc.hInstance, NULL);
        CHECK(win != NULL);
        CHECK(paint_window_black(pGetWindowDC, pReleaseDC, pPatBlt, win, 100, 80));

        HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        HANDLE sec = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 65536u, NULL);
        CHECK(ev != NULL && sec != NULL);

        unsigned char raw_touch[VIS_TOUCH_INFO_SIZE + 4u];
        memset(raw_touch, 0x5A, sizeof(raw_touch));
        build_touch_info(raw_touch + 1u, 0u, 100, 95, VIS_PF_INRANGE | VIS_PF_INCONTACT | VIS_PF_DOWN);
        CHECK(pInjectTouchInput(1u, raw_touch + 1u));

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(pPeekMessageW(&msg, win, VIS_WM_POINTERDOWN, VIS_WM_POINTERDOWN, PM_REMOVE));
        UINT32 pid = (UINT32)(msg.wParam & 0xFFFFu);
        CHECK(pid >= 2u);

        // Odd-aligned default desktop LUID.
        uint8_t odd_luid[10];
        memset(odd_luid, 0xCC, sizeof(odd_luid));
        uint64_t luid_val = VIS_DEFAULT_LUID;
        memcpy(odd_luid + 1u, &luid_val, sizeof(luid_val));

        CHECK(ResetEvent(ev));
        CHECK(pNtDesktopCaptureBits(
            (const uint64_t *)(const void *)(odd_luid + 1u),
            60, 60, 100u, 80u, VIS_DXGI_BGRA8_UNORM, ev, sec) == VIS_STATUS_SUCCESS);
        CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
        uint8_t *view = (uint8_t *)MapViewOfFile(sec, FILE_MAP_READ, 0, 0, 100u * 80u * 4u);
        CHECK(view != NULL);
        // Contact at screen (100, 95) -> capture (40, 35) must be non-zero; (5, 5) black.
        CHECK(bgra_nonzero(view, 100, 40, 35));
        CHECK(!bgra_nonzero(view, 100, 5, 5));
        CHECK(UnmapViewOfFile(view));

        // Hide contact via #2539 -> desktop capture now clean at (40, 35).
        SetLastError(0x84842539u);
        CHECK(pHideOrd2539(pid));
        CHECK(GetLastError() == 0x84842539u);

        CHECK(ResetEvent(ev));
        CHECK(pNtDesktopCaptureBits(
            (const uint64_t *)(const void *)(odd_luid + 1u),
            60, 60, 100u, 80u, VIS_DXGI_BGRA8_UNORM, ev, sec) == VIS_STATUS_SUCCESS);
        CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
        view = (uint8_t *)MapViewOfFile(sec, FILE_MAP_READ, 0, 0, 100u * 80u * 4u);
        CHECK(view != NULL);
        CHECK(!bgra_nonzero(view, 100, 40, 35));
        CHECK(!bgra_nonzero(view, 100, 5, 5));
        CHECK(UnmapViewOfFile(view));

        build_touch_info(raw_touch + 1u, 0u, 100, 95, VIS_PF_UP);
        CHECK(pInjectTouchInput(1u, raw_touch + 1u));
        CHECK(CloseHandle(sec));
        CHECK(CloseHandle(ev));
        CHECK(pDestroyWindow(win));
    }

    // =========================================================================
    // 4. TOUCH_FEEDBACK_NONE + explicit DwmShowContact suppression via #2539.
    // =========================================================================
    {
        HWND win = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
            40, 40, 140, 100, NULL, NULL, wc.hInstance, NULL);
        CHECK(win != NULL);
        CHECK(paint_window_black(pGetWindowDC, pReleaseDC, pPatBlt, win, 140, 100));

        CHECK(pInitializeTouchInjection(1u, VIS_FEEDBACK_NONE));
        unsigned char raw_touch[VIS_TOUCH_INFO_SIZE + 4u];
        build_touch_info(raw_touch + 1u, 0u, 90, 85, VIS_PF_INRANGE | VIS_PF_INCONTACT | VIS_PF_DOWN);
        CHECK(pInjectTouchInput(1u, raw_touch + 1u));

        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(pPeekMessageW(&msg, win, VIS_WM_POINTERDOWN, VIS_WM_POINTERDOWN, PM_REMOVE));
        UINT32 pid = (UINT32)(msg.wParam & 0xFFFFu);
        CHECK(pid >= 2u);

        // TOUCH_FEEDBACK_NONE -> no automatic ring.
        memset(bits, 0, 140u * 100u * 4u);
        CHECK(pPrintWindow(win, dc, VIS_PW_CLIENTONLY));
        CHECK(pGetPixel(dc, 50, 45) == 0);

        // Explicit DwmShowContact enables ring in PrintWindow.
        CHECK(pDwmShowContact(pid, VIS_DWMSC_ALL) == S_OK);
        memset(bits, 0, 140u * 100u * 4u);
        CHECK(pPrintWindow(win, dc, VIS_PW_CLIENTONLY));
        CHECK(pGetPixel(dc, 50, 45) != 0);

        // NtUserHidePointerContactVisualization suppresses the ring.
        SetLastError(0x95952539u);
        CHECK(pNtUserHidePointerContactVisualization(pid));
        CHECK(GetLastError() == 0x95952539u);
        memset(bits, 0, 140u * 100u * 4u);
        CHECK(pPrintWindow(win, dc, VIS_PW_CLIENTONLY));
        CHECK(pGetPixel(dc, 50, 45) == 0);

        build_touch_info(raw_touch + 1u, 0u, 90, 85, VIS_PF_UP);
        CHECK(pInjectTouchInput(1u, raw_touch + 1u));
        CHECK(pDestroyWindow(win));
    }

    // =========================================================================
    // 5. SetWindowFeedbackSetting (unaligned) + synthetic PT_PEN device +
    //    device teardown + callback revalidation on WM_PAINT self-destroy.
    // =========================================================================
    {
        HWND win = pCreateWindowExW(
            0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
            40, 40, 140, 100, NULL, NULL, wc.hInstance, NULL);
        CHECK(win != NULL);
        CHECK(paint_window_black(pGetWindowDC, pReleaseDC, pPatBlt, win, 140, 100));

        // Disable touch contact visualization on window via unaligned BOOL buffer.
        unsigned char raw_bool[8];
        memset(raw_bool, 0xAA, sizeof(raw_bool));
        BOOL disabled = FALSE;
        memcpy(raw_bool + 1u, &disabled, sizeof(disabled));
        CHECK(pNtUserSetWindowFeedbackSetting(win, VIS_FEEDBACK_TOUCH_VIS, 0u, 4u, raw_bool + 1u));

        HANDLE touch_dev = pCreateSyntheticPointerDevice(VIS_PT_TOUCH, 1u, VIS_FEEDBACK_DEFAULT);
        CHECK(touch_dev != NULL);
        unsigned char raw_pti[VIS_PTI_SIZE + 4u];
        build_touch_pti(raw_pti + 1u, 0u, 90, 80, VIS_PF_INRANGE | VIS_PF_INCONTACT | VIS_PF_DOWN);
        CHECK(pInjectSyntheticPointerInput(touch_dev, raw_pti + 1u, 1u));
        MSG msg;
        memset(&msg, 0, sizeof(msg));
        CHECK(pPeekMessageW(&msg, win, VIS_WM_POINTERDOWN, VIS_WM_POINTERDOWN, PM_REMOVE));
        UINT32 tpid = (UINT32)(msg.wParam & 0xFFFFu);
        CHECK(tpid >= 2u);
        memset(bits, 0, 140u * 100u * 4u);
        CHECK(pPrintWindow(win, dc, VIS_PW_CLIENTONLY));
        CHECK(pGetPixel(dc, 50, 40) == 0);
        // Active node still exists so hide succeeds.
        CHECK(pHideOrd2539(tpid));
        pDestroySyntheticPointerDevice(touch_dev);
        SetLastError(0xA6A62539u);
        CHECK(!pHideOrd2539(tpid));
        CHECK(GetLastError() == 0xA6A62539u);

        // Synthetic PT_PEN device with POINTER_FEEDBACK_DEFAULT.
        HANDLE pen_dev = pCreateSyntheticPointerDevice(VIS_PT_PEN, 1u, VIS_FEEDBACK_DEFAULT);
        CHECK(pen_dev != NULL);
        build_pen_pti(raw_pti + 1u, 0u, 105, 85,
                      VIS_PF_INRANGE | VIS_PF_INCONTACT | VIS_PF_DOWN, 1u, 512u);
        CHECK(pInjectSyntheticPointerInput(pen_dev, raw_pti + 1u, 1u));
        CHECK(pPeekMessageW(&msg, win, VIS_WM_POINTERDOWN, VIS_WM_POINTERDOWN, PM_REMOVE));
        UINT32 ppid = (UINT32)(msg.wParam & 0xFFFFu);
        CHECK(ppid >= 2u);
        memset(bits, 0, 140u * 100u * 4u);
        CHECK(pPrintWindow(win, dc, VIS_PW_CLIENTONLY));
        CHECK(pGetPixel(dc, 65, 45) != 0);
        CHECK(pNtUserHidePointerContactVisualization(ppid));
        memset(bits, 0, 140u * 100u * 4u);
        CHECK(pPrintWindow(win, dc, VIS_PW_CLIENTONLY));
        CHECK(pGetPixel(dc, 65, 45) == 0);
        // Pen lift keeping IN_RANGE (hover) leaves node active until device removal.
        build_pen_pti(raw_pti + 1u, 0u, 105, 85, VIS_PF_INRANGE | VIS_PF_UP, 0u, 0u);
        CHECK(pInjectSyntheticPointerInput(pen_dev, raw_pti + 1u, 1u));
        CHECK(pHideOrd2539(ppid));
        pDestroySyntheticPointerDevice(pen_dev);
        SetLastError(0xB7B72539u);
        CHECK(!pHideOrd2539(ppid));
        CHECK(GetLastError() == 0xB7B72539u);

        // Callback revalidation: destroy target window inside PrintWindow's WM_PAINT.
        CHECK(pInitializeTouchInjection(1u, VIS_FEEDBACK_DEFAULT));
        unsigned char raw_cb[VIS_TOUCH_INFO_SIZE + 4u];
        build_touch_info(raw_cb + 1u, 0u, 85, 80, VIS_PF_INRANGE | VIS_PF_INCONTACT | VIS_PF_DOWN);
        CHECK(pInjectTouchInput(1u, raw_cb + 1u));
        CHECK(pPeekMessageW(&msg, win, VIS_WM_POINTERDOWN, VIS_WM_POINTERDOWN, PM_REMOVE));
        UINT32 cb_pid = (UINT32)(msg.wParam & 0xFFFFu);
        CHECK(cb_pid >= 2u);
        InterlockedExchange(&g_destroy_on_paint, 1);
        CHECK(!pPrintWindow(win, dc, VIS_PW_CLIENTONLY));
        SetLastError(0xC8C82539u);
        CHECK(!pNtUserHidePointerContactVisualization(cb_pid));
        CHECK(GetLastError() == 0xC8C82539u);
    }

    CHECK(pSelectObject(dc, old_bm) != NULL);
    CHECK(pDeleteObject(dib));
    CHECK(pDeleteDC(dc));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(FreeLibrary(dwm));
    CHECK(FreeLibrary(g32));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(w32u));

    puts("PASS zero_visual297");
    return 0;
}
