// Verified Win64 dynamic guest test for default desktop thumbnail syscall
// (win32u/desktop298.rs) and its live PrintWindow desktop-thumbnail consumer:
//   - win32u!NtUserUpdateDefaultDesktopThumbnail
//
// Retail Win64/x86 evidence:
// - Windows 10 10.0.19041 (x86 _NtUserUpdateDefaultDesktopThumbnail@20, x64
//   0x204270..0x2043c7), Windows 11 10.0.22000 (0x2023e0..0x202534), and
//   Windows 11 10.0.26100.863 (0x2a9410..0x2a9580, DwmAsyncUpdateDefaultDesktopThumbnail
//   0x314b10..0x314bd4) win32kfull.sys + win32kfull.pdb:
//   - 5 args: (HWND, const RECT *dst, const RECT *src, BYTE opacity, DWORD flags) -> BOOL.
//   - No shell-process or DWM-process gate; enforces default interactive desktop
//     (grpdeskIODefault -> STATUS_ACCESS_DENIED / ERROR_ACCESS_DENIED = 5).
//   - ValidateHwnd runs before probing dst/src (ERROR_INVALID_WINDOW_HANDLE = 1400).
//   - Unreadable dst/src caught by __except(1) -> FALSE preserving LastError.
//   - _IsTopLevelWindow + IsWindowDesktopComposed reject DESKTOP_HWND, WS_CHILD,
//     and HWND_MESSAGE windows with ERROR_INVALID_HANDLE (6).
//   - Relays ALPC 0x4000004b to uDWM!CWindowList::DesktopThumbnailChange:
//     flags & 0x00200000 detaches, otherwise attaches/updates live Z-ordered
//     desktop thumbnail composited in PrintWindow.
// - Withheld candidate: win32u!NtUserSetCoveredWindowStates & user32!#2542
//   (SetCoveredWindowStates) strictly gate on IsCurrentProcessDwm() (dwm.exe
//   only -> ERROR_ACCESS_DENIED), have a retired inert body in 26100 with zero
//   observable state/consumer, are absent in 19041/22000, and reuse user32
//   ordinal #2542 (10240 NtUserRegisterShellPTPListener vs 26100/28000).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE                  0x4000u
#define DWM_DESKTOP_THUMBNAIL_REMOVE 0x00200000u
#define DWMWA_EXCLUDED_FROM_PEEK_LOC 12u
#define DWMWA_CLOAK_LOC              13u
#define PW_CLIENTONLY_LOC            1u

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef E_NOTIMPL
#define E_NOTIMPL ((HRESULT)0x80004001u)
#endif
#ifndef DESKTOP_WRITEOBJECTS
#define DESKTOP_WRITEOBJECTS 0x0080u
#endif
#ifndef BLACKNESS
#define BLACKNESS 0x00000042u
#endif
#ifndef SW_HIDE
#define SW_HIDE 0
#endif
#ifndef SW_SHOW
#define SW_SHOW 5
#endif
#ifndef S_OK
#define S_OK ((HRESULT)0)
#endif
#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif
#ifndef WINSTA_ALL_ACCESS
#define WINSTA_ALL_ACCESS 0x000F037Fu
#endif
#ifndef HWND_MESSAGE
#define HWND_MESSAGE ((HWND)(intptr_t)-3)
#endif

typedef BOOL    (WINAPI *PFN_NtUserUpdateDefaultDesktopThumbnail)(
    HWND, const RECT *, const RECT *, BYTE, DWORD);
typedef HRESULT (WINAPI *PFN_DwmpUpdateDesktopThumbnail)(
    HWND, const RECT *, const RECT *, BYTE, DWORD);
typedef HRESULT (WINAPI *PFN_DwmSetWindowAttribute)(HWND, DWORD, const void *, DWORD);

typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef ATOM    (WINAPI *PFN_RegisterClassW)(const WNDCLASSW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *PFN_ShowWindow)(HWND, int);
typedef HWND    (WINAPI *PFN_GetDesktopWindow)(void);
typedef HDC     (WINAPI *PFN_GetWindowDC)(HWND);
typedef int     (WINAPI *PFN_ReleaseDC)(HWND, HDC);
typedef HDC     (WINAPI *PFN_BeginPaint)(HWND, PAINTSTRUCT *);
typedef BOOL    (WINAPI *PFN_EndPaint)(HWND, const PAINTSTRUCT *);
typedef BOOL    (WINAPI *PFN_PrintWindow)(HWND, HDC, UINT);
typedef HWINSTA (WINAPI *PFN_CreateWindowStationW)(LPCWSTR, DWORD, ACCESS_MASK, LPSECURITY_ATTRIBUTES);
typedef HWINSTA (WINAPI *PFN_GetProcessWindowStation)(void);
typedef BOOL    (WINAPI *PFN_SetProcessWindowStation)(HWINSTA);
typedef BOOL    (WINAPI *PFN_CloseWindowStation)(HWINSTA);
typedef HDESK   (WINAPI *PFN_CreateDesktopW)(
    LPCWSTR, LPCWSTR, void *, DWORD, ACCESS_MASK, LPSECURITY_ATTRIBUTES);
typedef HDESK   (WINAPI *PFN_GetThreadDesktop)(DWORD);
typedef BOOL    (WINAPI *PFN_SetThreadDesktop)(HDESK);
typedef BOOL    (WINAPI *PFN_CloseDesktop)(HDESK);

typedef HDC     (WINAPI *PFN_CreateCompatibleDC)(HDC);
typedef BOOL    (WINAPI *PFN_DeleteDC)(HDC);
typedef HBITMAP (WINAPI *PFN_CreateDIBSection)(
    HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef HGDIOBJ (WINAPI *PFN_SelectObject)(HDC, HGDIOBJ);
typedef BOOL    (WINAPI *PFN_DeleteObject)(HGDIOBJ);
typedef BOOL    (WINAPI *PFN_PatBlt)(HDC, int, int, int, int, DWORD);
typedef COLORREF (WINAPI *PFN_SetPixel)(HDC, int, int, COLORREF);
typedef COLORREF (WINAPI *PFN_GetPixel)(HDC, int, int);

static PFN_DefWindowProcW g_defproc = NULL;
static PFN_BeginPaint g_begin_paint = NULL;
static PFN_EndPaint g_end_paint = NULL;
static PFN_PatBlt g_pat_blt = NULL;
static PFN_DestroyWindow g_destroy_window = NULL;
static PFN_NtUserUpdateDefaultDesktopThumbnail g_update_thumb = NULL;
static volatile LONG g_paint_action = 0;

static LRESULT CALLBACK desktop298_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_ERASEBKGND) {
        return 1;
    }
    if (msg == WM_PAINT) {
        LONG act = InterlockedExchange(&g_paint_action, 0);
        if (act == 1) {
            RECT shifted_dst = { 20, 20, 40, 40 };
            RECT full_src = { 0, 0, 40, 40 };
            g_update_thumb(hwnd, &shifted_dst, &full_src, 255, 0);
        } else if (act == 2) {
            RECT zero_rc = { 0, 0, 0, 0 };
            g_update_thumb(hwnd, &zero_rc, &zero_rc, 0, DWM_DESKTOP_THUMBNAIL_REMOVE);
        } else if (act == 3) {
            g_destroy_window(hwnd);
            return 0;
        } else if (act == 4) {
            RECT shifted_dst = { 20, 20, 40, 40 };
            RECT full_src = { 0, 0, 40, 40 };
            g_update_thumb(hwnd, &shifted_dst, &full_src, 255, 1u);
        }
        PAINTSTRUCT ps;
        HDC dc = g_begin_paint(hwnd, &ps);
        if (dc != NULL) {
            g_pat_blt(dc, 0, 0, 40, 40, BLACKNESS);
            g_end_paint(hwnd, &ps);
        }
        return 0;
    }
    return g_defproc(hwnd, msg, wp, lp);
}

static void paint_solid(
    PFN_GetWindowDC pGetWindowDC,
    PFN_ReleaseDC pReleaseDC,
    PFN_SetPixel pSetPixel,
    HWND hwnd,
    int w,
    int h,
    COLORREF color
) {
    HDC dc = pGetWindowDC(hwnd);
    if (!dc) return;
    for (int y = 0; y < h; ++y) {
        for (int x = 0; x < w; ++x) {
            pSetPixel(dc, x, y, color);
        }
    }
    pReleaseDC(hwnd, dc);
}

typedef struct {
    PFN_NtUserUpdateDefaultDesktopThumbnail fn;
    HANDLE start_event;
    HWND target;
    int failed;
} RaceCtx;

static DWORD WINAPI race_worker(LPVOID param) {
    RaceCtx *ctx = (RaceCtx *)param;
    if (WaitForSingleObject(ctx->start_event, 5000u) != WAIT_OBJECT_0) {
        ctx->failed = 1;
        return 1;
    }
    RECT dst = { 0, 0, 20, 20 };
    RECT src = { 0, 0, 40, 40 };
    RECT zero_rc = { 0, 0, 0, 0 };
    for (int i = 0; i < 48; ++i) {
        if ((i & 1) == 0) {
            if (!ctx->fn(ctx->target, &dst, &src, 255, 0)) {
                ctx->failed = 2;
                return 1;
            }
        } else {
            if (!ctx->fn(ctx->target, &zero_rc, &zero_rc, 0, DWM_DESKTOP_THUMBNAIL_REMOVE)) {
                ctx->failed = 3;
                return 1;
            }
        }
    }
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE u32 = LoadLibraryW(L"user32.dll");
    HMODULE g32 = LoadLibraryW(L"gdi32.dll");
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll");
    CHECK(k32 && w32u && u32 && g32 && dwm);
    CHECK(is_port_builtin(k32) && is_port_builtin(w32u) && is_port_builtin(u32)
          && is_port_builtin(g32) && is_port_builtin(dwm));

    BIND(w32u, NtUserUpdateDefaultDesktopThumbnail, PFN_NtUserUpdateDefaultDesktopThumbnail);
    PFN_DwmpUpdateDesktopThumbnail pDwmpUpdateDesktopThumbnail =
        (PFN_DwmpUpdateDesktopThumbnail)(void *)GetProcAddress(dwm, (LPCSTR)(uintptr_t)142u);
    CHECK(pDwmpUpdateDesktopThumbnail != NULL);
    BIND(dwm, DwmSetWindowAttribute, PFN_DwmSetWindowAttribute);

    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);
    BIND(u32, RegisterClassW, PFN_RegisterClassW);
    BIND(u32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, ShowWindow, PFN_ShowWindow);
    BIND(u32, GetDesktopWindow, PFN_GetDesktopWindow);
    BIND(u32, GetWindowDC, PFN_GetWindowDC);
    BIND(u32, ReleaseDC, PFN_ReleaseDC);
    BIND(u32, BeginPaint, PFN_BeginPaint);
    BIND(u32, EndPaint, PFN_EndPaint);
    BIND(u32, PrintWindow, PFN_PrintWindow);
    BIND(u32, CreateWindowStationW, PFN_CreateWindowStationW);
    BIND(u32, GetProcessWindowStation, PFN_GetProcessWindowStation);
    BIND(u32, SetProcessWindowStation, PFN_SetProcessWindowStation);
    BIND(u32, CloseWindowStation, PFN_CloseWindowStation);
    BIND(u32, CreateDesktopW, PFN_CreateDesktopW);
    BIND(u32, GetThreadDesktop, PFN_GetThreadDesktop);
    BIND(u32, SetThreadDesktop, PFN_SetThreadDesktop);
    BIND(u32, CloseDesktop, PFN_CloseDesktop);

    BIND(g32, CreateCompatibleDC, PFN_CreateCompatibleDC);
    BIND(g32, DeleteDC, PFN_DeleteDC);
    BIND(g32, CreateDIBSection, PFN_CreateDIBSection);
    BIND(g32, SelectObject, PFN_SelectObject);
    BIND(g32, DeleteObject, PFN_DeleteObject);
    BIND(g32, PatBlt, PFN_PatBlt);
    BIND(g32, SetPixel, PFN_SetPixel);
    BIND(g32, GetPixel, PFN_GetPixel);

    g_defproc = pDefWindowProcW;
    g_begin_paint = pBeginPaint;
    g_end_paint = pEndPaint;
    g_pat_blt = pPatBlt;
    g_destroy_window = pDestroyWindow;
    g_update_thumb = pNtUserUpdateDefaultDesktopThumbnail;

    // Guard-page fixture (16 KiB ARM64 host page stride).
    BYTE *guard_pair = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    WNDCLASSW wc;
    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = desktop298_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ZeroDesktop298Class";
    CHECK(pRegisterClassW(&wc) != 0);

    HWND dest = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
        240, 240, 40, 40, NULL, NULL, wc.hInstance, NULL);
    HWND src_back = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
        10, 10, 24, 24, NULL, NULL, wc.hInstance, NULL);
    HWND src_front = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
        18, 18, 16, 16, NULL, NULL, wc.hInstance, NULL);
    HWND child = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_CHILD | WS_VISIBLE,
        2, 2, 10, 10, dest, NULL, wc.hInstance, NULL);
    HWND msg_only = pCreateWindowExW(
        0, wc.lpszClassName, NULL, 0,
        0, 0, 10, 10, HWND_MESSAGE, NULL, wc.hInstance, NULL);
    HWND desktop = pGetDesktopWindow();
    CHECK(dest && src_back && src_front && child && msg_only && desktop);

    RECT valid_dst = { 0, 0, 20, 20 };
    RECT valid_src = { 0, 0, 40, 40 };
    RECT zero_rc = { 0, 0, 0, 0 };
    const DWORD sentinel = 0x2980BEEFu;

    // 1. ValidateHwnd precedence & top-level / pointer validation.
    SetLastError(sentinel);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(
        (HWND)(uintptr_t)0xdeadbeefu, NULL, NULL, 255, 0));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // Unreadable / low / guard-straddling pointers fail preserving LastError.
    const RECT *straddle = (const RECT *)(void *)(guard_pair + PAGE_STRIDE - 8u);
    const RECT *noaccess = (const RECT *)(void *)(guard_pair + PAGE_STRIDE);
    const RECT *low_ptr = (const RECT *)(uintptr_t)0x100u;

    SetLastError(sentinel);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, NULL, &valid_src, 255, 0));
    CHECK(GetLastError() == sentinel);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, &valid_dst, NULL, 255, 0));
    CHECK(GetLastError() == sentinel);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, low_ptr, &valid_src, 255, 0));
    CHECK(GetLastError() == sentinel);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, &valid_dst, low_ptr, 255, 0));
    CHECK(GetLastError() == sentinel);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, straddle, &valid_src, 255, 0));
    CHECK(GetLastError() == sentinel);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, &valid_dst, straddle, 255, 0));
    CHECK(GetLastError() == sentinel);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, noaccess, &valid_src, 255, 0));
    CHECK(GetLastError() == sentinel);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(NULL, &valid_dst, straddle, 255, 0));
    CHECK(GetLastError() == sentinel);

    // Non-top-level windows (DESKTOP_HWND, child, HWND_MESSAGE) -> ERROR_INVALID_HANDLE (6).
    SetLastError(sentinel);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(desktop, NULL, &valid_src, 255, 0));
    CHECK(GetLastError() == sentinel);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(desktop, &valid_dst, &valid_src, 255, 0));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(child, &valid_dst, &valid_src, 255, 0));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(msg_only, &valid_dst, &valid_src, 255, 0));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    // Unsupported flags fail honestly with ERROR_NOT_SUPPORTED / E_NOTIMPL.
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, &valid_dst, &valid_src, 255, 1u));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(
        dest, &valid_dst, &valid_src, 0, DWM_DESKTOP_THUMBNAIL_REMOVE | 1u));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(NULL, &valid_dst, &valid_src, 255, 1u));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(pDwmpUpdateDesktopThumbnail(dest, &valid_dst, &valid_src, 255, 1u) == E_NOTIMPL);

    // Bounded inputs: empty, oversized, overflowing, and off-monitor rects fail.
    RECT empty_rc = { 10, 10, 10, 20 };
    RECT huge_rc = { 0, 0, 40000, 10 };
    RECT overflow_rc = { INT32_MIN, 0, 10, 10 };
    RECT off_monitor = { -50000, -50000, -49980, -49980 };
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, &empty_rc, &valid_src, 255, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, &huge_rc, &valid_src, 255, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, &overflow_rc, &valid_src, 255, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, &valid_dst, &off_monitor, 255, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(NULL, &valid_dst, &off_monitor, 255, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // NULL hwnd on default interactive desktop succeeds preserving LastError.
    SetLastError(sentinel);
    CHECK(pNtUserUpdateDefaultDesktopThumbnail(NULL, &valid_dst, &valid_src, 255, 0));
    CHECK(GetLastError() == sentinel);

    // 2. Paint overlapping guest top-level windows and verify PrintWindow compositing.
    const COLORREF color_back = RGB(34, 68, 204);
    const COLORREF color_front = RGB(68, 204, 34);
    paint_solid(pGetWindowDC, pReleaseDC, pSetPixel, src_back, 24, 24, color_back);
    paint_solid(pGetWindowDC, pReleaseDC, pSetPixel, src_front, 16, 16, color_front);

    // Odd-aligned RECT buffers surrounded by sentinel guard bytes.
    BYTE raw_rc[40];
    memset(raw_rc, 0x3cu, sizeof(raw_rc));
    memcpy(raw_rc + 1, &valid_dst, sizeof(RECT));
    memcpy(raw_rc + 19, &valid_src, sizeof(RECT));
    const RECT *p_dst = (const RECT *)(void *)(raw_rc + 1);
    const RECT *p_src = (const RECT *)(void *)(raw_rc + 19);

    SetLastError(sentinel);
    CHECK(pNtUserUpdateDefaultDesktopThumbnail(dest, p_dst, p_src, 255, 0));
    CHECK(GetLastError() == sentinel);
    CHECK(raw_rc[0] == 0x3cu && raw_rc[17] == 0x3cu
          && raw_rc[18] == 0x3cu && raw_rc[35] == 0x3cu);

    HDC dc = pCreateCompatibleDC(NULL);
    BITMAPINFO bmi;
    memset(&bmi, 0, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biWidth = 40;
    bmi.bmiHeader.biHeight = -40;
    void *bits = NULL;
    HBITMAP dib = pCreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &bits, NULL, 0);
    CHECK(dc && dib && bits);
    HGDIOBJ old_bm = pSelectObject(dc, dib);

    // src_back (10..34) -> (5..17); src_front (18..34) -> (9..17) on top.
    memset(bits, 0, 40u * 40u * 4u);
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    CHECK(pGetPixel(dc, 1, 1) == 0);
    CHECK(pGetPixel(dc, 6, 6) == color_back);
    CHECK(pGetPixel(dc, 12, 12) == color_front);

    // 3. Default-desktop privilege gate: non-interactive station -> ERROR_ACCESS_DENIED (5).
    {
        HWINSTA prev_ws = pGetProcessWindowStation();
        CHECK(prev_ws != NULL);
        HWINSTA non_inter = pCreateWindowStationW(
            L"ZeroDesktop298NonInteractive", 0, WINSTA_ALL_ACCESS, NULL);
        CHECK(non_inter != NULL);
        CHECK(pSetProcessWindowStation(non_inter));

        CHECK(!pNtUserUpdateDefaultDesktopThumbnail(
            dest, &zero_rc, &zero_rc, 0, DWM_DESKTOP_THUMBNAIL_REMOVE));
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(!pNtUserUpdateDefaultDesktopThumbnail(NULL, &valid_dst, &valid_src, 255, 0));
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);

        CHECK(pSetProcessWindowStation(prev_ws));
        CHECK(pCloseWindowStation(non_inter));

        // Denied removal left existing thumbnail intact.
        memset(bits, 0, 40u * 40u * 4u);
        CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
        CHECK(pGetPixel(dc, 12, 12) == color_front);
    }

    // 3b. Default-desktop gate via real station::desktop_has_windows semantics:
    //     a write-only Default desktop handle lacks DESKTOP_READOBJECTS -> ERROR_ACCESS_DENIED.
    {
        HDESK prev_desk = pGetThreadDesktop(GetCurrentThreadId());
        CHECK(prev_desk != NULL);
        HDESK write_only = pCreateDesktopW(
            L"Default", NULL, NULL, 0, DESKTOP_WRITEOBJECTS, NULL);
        CHECK(write_only != NULL);
        CHECK(pSetThreadDesktop(write_only));

        CHECK(!pNtUserUpdateDefaultDesktopThumbnail(
            dest, &zero_rc, &zero_rc, 0, DWM_DESKTOP_THUMBNAIL_REMOVE));
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(!pNtUserUpdateDefaultDesktopThumbnail(NULL, &valid_dst, &valid_src, 255, 0));
        CHECK(GetLastError() == ERROR_ACCESS_DENIED);

        CHECK(pSetThreadDesktop(prev_desk));
        CHECK(pCloseDesktop(write_only));

        // Denied removal left existing thumbnail intact.
        memset(bits, 0, 40u * 40u * 4u);
        CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
        CHECK(pGetPixel(dc, 12, 12) == color_front);
    }

    // 4. Opacity blending, opacity=0 skip, cloak, excluded-from-peek, ShowWindow, remove.
    CHECK(pNtUserUpdateDefaultDesktopThumbnail(dest, p_dst, p_src, 128, 0));
    memset(bits, 0, 40u * 40u * 4u);
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    COLORREF blended = pGetPixel(dc, 12, 12);
    CHECK(blended != 0 && blended != color_front);

    CHECK(pNtUserUpdateDefaultDesktopThumbnail(dest, p_dst, p_src, 0, 0));
    memset(bits, 0, 40u * 40u * 4u);
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    CHECK(pGetPixel(dc, 12, 12) == 0);

    CHECK(pNtUserUpdateDefaultDesktopThumbnail(dest, p_dst, p_src, 255, 0));

    DWORD one = 1u, zero = 0u;
    CHECK(pDwmSetWindowAttribute(src_front, DWMWA_CLOAK_LOC, &one, sizeof(one)) == S_OK);
    memset(bits, 0, 40u * 40u * 4u);
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    CHECK(pGetPixel(dc, 12, 12) == color_back);
    CHECK(pDwmSetWindowAttribute(src_front, DWMWA_CLOAK_LOC, &zero, sizeof(zero)) == S_OK);

    CHECK(pDwmSetWindowAttribute(
        src_front, DWMWA_EXCLUDED_FROM_PEEK_LOC, &one, sizeof(one)) == S_OK);
    memset(bits, 0, 40u * 40u * 4u);
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    CHECK(pGetPixel(dc, 12, 12) == color_back);
    CHECK(pDwmSetWindowAttribute(
        src_front, DWMWA_EXCLUDED_FROM_PEEK_LOC, &zero, sizeof(zero)) == S_OK);

    pShowWindow(src_front, SW_HIDE);
    memset(bits, 0, 40u * 40u * 4u);
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    CHECK(pGetPixel(dc, 12, 12) == color_back);
    pShowWindow(src_front, SW_SHOW);

    // Remove flag (0x00200000) detaches even with zeroed RECTs.
    SetLastError(sentinel);
    CHECK(pNtUserUpdateDefaultDesktopThumbnail(
        dest, &zero_rc, &zero_rc, 0, DWM_DESKTOP_THUMBNAIL_REMOVE));
    CHECK(GetLastError() == sentinel);
    memset(bits, 0, 40u * 40u * 4u);
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    CHECK(pGetPixel(dc, 6, 6) == 0);

    // Single-store interop: attach via dwmapi!#142, composite, detach via win32u syscall.
    CHECK(pDwmpUpdateDesktopThumbnail(dest, p_dst, p_src, 255, 0) == S_OK);
    memset(bits, 0, 40u * 40u * 4u);
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    CHECK(pGetPixel(dc, 12, 12) == color_front);
    CHECK(pNtUserUpdateDefaultDesktopThumbnail(
        dest, &zero_rc, &zero_rc, 0, DWM_DESKTOP_THUMBNAIL_REMOVE));
    memset(bits, 0, 40u * 40u * 4u);
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    CHECK(pGetPixel(dc, 12, 12) == 0);

    // 5. Callback revalidation inside WM_PAINT during PrintWindow.
    CHECK(pNtUserUpdateDefaultDesktopThumbnail(dest, p_dst, p_src, 255, 0));

    // Action 4: rejected unsupported-flag call inside WM_PAINT leaves thumbnail unchanged.
    InterlockedExchange(&g_paint_action, 4);
    memset(bits, 0, 40u * 40u * 4u);
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    CHECK(pGetPixel(dc, 12, 12) == color_front);
    CHECK(pGetPixel(dc, 32, 32) == 0);

    // Action 1: WM_PAINT shifts destination to (20..40, 20..40).
    InterlockedExchange(&g_paint_action, 1);
    memset(bits, 0, 40u * 40u * 4u);
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    CHECK(pGetPixel(dc, 12, 12) == 0);
    CHECK(pGetPixel(dc, 32, 32) == color_front);

    // Action 2: WM_PAINT detaches thumbnail.
    InterlockedExchange(&g_paint_action, 2);
    memset(bits, 0, 40u * 40u * 4u);
    CHECK(pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    CHECK(pGetPixel(dc, 32, 32) == 0);

    // Action 3: re-attach, then DestroyWindow(dest) inside WM_PAINT.
    CHECK(pNtUserUpdateDefaultDesktopThumbnail(dest, p_dst, p_src, 255, 0));
    InterlockedExchange(&g_paint_action, 3);
    CHECK(!pPrintWindow(dest, dc, PW_CLIENTONLY_LOC));
    CHECK(!pNtUserUpdateDefaultDesktopThumbnail(dest, p_dst, p_src, 255, 0));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // 6. Concurrent update/remove + PrintWindow race test on a fresh target.
    HWND race_dest = pCreateWindowExW(
        0, wc.lpszClassName, NULL, WS_POPUP | WS_VISIBLE,
        290, 290, 40, 40, NULL, NULL, wc.hInstance, NULL);
    CHECK(race_dest != NULL);
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    RaceCtx rctx;
    rctx.fn = pNtUserUpdateDefaultDesktopThumbnail;
    rctx.start_event = ev;
    rctx.target = race_dest;
    rctx.failed = 0;
    HANDLE th = CreateThread(NULL, 0, race_worker, &rctx, 0, NULL);
    CHECK(th != NULL);
    CHECK(SetEvent(ev));
    for (int i = 0; i < 32; ++i) {
        CHECK(pPrintWindow(race_dest, dc, PW_CLIENTONLY_LOC));
    }
    CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
    CHECK(rctx.failed == 0);
    CHECK(CloseHandle(th));
    CHECK(CloseHandle(ev));

    CHECK(pDestroyWindow(race_dest));
    CHECK(pDestroyWindow(msg_only));
    CHECK(pDestroyWindow(src_front));
    CHECK(pDestroyWindow(src_back));
    CHECK(pSelectObject(dc, old_bm) != NULL);
    CHECK(pDeleteObject(dib));
    CHECK(pDeleteDC(dc));
    CHECK(pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE));
    CHECK(FreeLibrary(dwm));
    CHECK(FreeLibrary(g32));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(w32u));

    puts("PASS zero_desktop298");
    return 0;
}
