// Win64 guest verification for 13 newly implemented named user32.dll exports
// (user32/named_more.rs):
// - DrawFrame
// - GetInputDesktop, LockWindowStation, UnlockWindowStation
// - MenuWindowProcA, MenuWindowProcW
// - SuppressWindowDisplayChange (#2684), IsWindowDisplayChangeSuppressed (#2685)
// - RegisterForTooltipDismissNotification (#2666), RegisterCloakedNotification (#2682)
// - SetCursorContents, ClientThreadSetup, UpdatePerUserSystemParameters
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef ERROR_INVALID_CURSOR_HANDLE
#define ERROR_INVALID_CURSOR_HANDLE 1402u
#endif

#define MN_SETHMENU_MSG       0x01E0u
#define MN_GETHMENU_MSG       0x01E1u
#define MM_SETMENUHANDLE_MSG  0x0400u
#define MM_GETMENUHANDLE_MSG  0x0401u
#define WM_DISPLAYCHANGE_MSG  0x007Eu
#define WM_SETTINGCHANGE_MSG  0x001Au
#define WM_MOUSEACTIVATE_MSG  0x0021u
#define WM_ERASEBKGND_MSG     0x0014u
#define WM_NCHITTEST_MSG      0x0084u
#define WM_SETTEXT_MSG        0x000Cu
#define WM_GETTEXT_MSG        0x000Du
#define WM_DESTROY_MSG        0x0002u

typedef BOOL    (WINAPI *DrawFrameFn)(HDC, const RECT *, DWORD, DWORD);
typedef HDESK   (WINAPI *GetInputDesktopFn)(void);
typedef BOOL    (WINAPI *WinStaBoolFn)(HWINSTA);
typedef LRESULT (WINAPI *MenuWndProcFn)(HWND, ULONG_PTR, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *SuppressDispFn)(HWND, BOOL);
typedef BOOL    (WINAPI *HwndBoolFn)(HWND);
typedef BOOL    (WINAPI *TooltipDismissFn)(HWND, DWORD);
typedef BOOL    (WINAPI *RegCloakFn)(HWND, BOOL);
typedef BOOL    (WINAPI *SetCursorContentsFn)(HCURSOR, const ICONINFO *);
typedef BOOL    (WINAPI *VoidBoolFn)(void);
typedef BOOL    (WINAPI *UpdatePerUserFn)(DWORD, BOOL);

typedef ATOM     (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL     (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT  (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL     (WINAPI *GetWinRectFn)(HWND, RECT *);
typedef BOOL     (WINAPI *GetUserObjInfoWFn)(HANDLE, int, PVOID, DWORD, LPDWORD);
typedef HWINSTA  (WINAPI *GetProcWinStaFn)(void);
typedef HWINSTA  (WINAPI *CreateWinStaWFn)(LPCWSTR, DWORD, ACCESS_MASK, LPSECURITY_ATTRIBUTES);
typedef BOOL     (WINAPI *CloseWinStaFn)(HWINSTA);
typedef HDESK    (WINAPI *GetThreadDeskFn)(DWORD);
typedef HMENU    (WINAPI *CreatePopupMenuFn)(void);
typedef BOOL     (WINAPI *DestroyMenuFn)(HMENU);
typedef DWORD    (WINAPI *GetSysColorFn)(int);
typedef BOOL     (WINAPI *SetSysColorsFn)(int, const int *, const COLORREF *);
typedef LONG     (WINAPI *ChangeDispWFn)(const DEVMODEW *, DWORD);
typedef HCURSOR  (WINAPI *CreateIconIndFn)(PICONINFO);
typedef BOOL     (WINAPI *GetIconInfoFn)(HICON, PICONINFO);
typedef BOOL     (WINAPI *DestroyIconFn)(HICON);
typedef BOOL     (WINAPI *IsGuiThreadFn)(BOOL);
typedef BOOL     (WINAPI *PostThreadMsgWFn)(DWORD, UINT, WPARAM, LPARAM);
typedef BOOL     (WINAPI *PeekMsgWFn)(MSG *, HWND, UINT, UINT, UINT);
typedef BOOL     (WINAPI *SpiWFn)(UINT, UINT, PVOID, UINT);

typedef HDC      (WINAPI *CreateCompatDcFn)(HDC);
typedef HBITMAP  (WINAPI *CreateCompatBmpFn)(HDC, int, int);
typedef HBITMAP  (WINAPI *CreateBitmapFn)(int, int, UINT, UINT, const VOID *);
typedef HBRUSH   (WINAPI *CreateSolidBrushFn)(COLORREF);
typedef HGDIOBJ  (WINAPI *SelectObjFn)(HDC, HGDIOBJ);
typedef HGDIOBJ  (WINAPI *GetCurObjFn)(HDC, UINT);
typedef BOOL     (WINAPI *PatBltFn)(HDC, int, int, int, int, DWORD);
typedef COLORREF (WINAPI *GetPixelFn)(HDC, int, int);
typedef BOOL     (WINAPI *DeleteObjFn)(HGDIOBJ);
typedef BOOL     (WINAPI *DeleteDcFn)(HDC);

typedef LONG (WINAPI *RegCreateKeyExWFn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegCloseKeyFn)(HKEY);

static DefWinProcWFn g_def_proc;
static volatile int g_disp_change_count;
static volatile int g_setting_change_count;

static LRESULT CALLBACK host_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_DISPLAYCHANGE_MSG) {
        g_disp_change_count++;
        return 0;
    }
    if (msg == WM_SETTINGCHANGE_MSG) {
        g_setting_change_count++;
        return 0;
    }
    return g_def_proc(hwnd, msg, wp, lp);
}

typedef struct {
    HWND main_hwnd;
    RegCloakFn reg_cloak;
    VoidBoolFn client_setup;
    IsGuiThreadFn is_gui_thread;
    PostThreadMsgWFn post_thread_msg;
    PeekMsgWFn peek_msg;
    int ok;
} WorkerCtx;

static DWORD WINAPI worker_thread_proc(LPVOID arg) {
    WorkerCtx *ctx = (WorkerCtx *)arg;
    ctx->ok = 0;

    // RegisterCloakedNotification must reject cross-thread calls with ERROR_ACCESS_DENIED.
    SetLastError(0);
    if (ctx->reg_cloak(ctx->main_hwnd, TRUE) || GetLastError() != ERROR_ACCESS_DENIED) {
        return 1;
    }

    // Fresh worker thread starts without a GUI queue; ClientThreadSetup creates it.
    if (ctx->is_gui_thread(FALSE) != FALSE) {
        return 2;
    }
    if (ctx->client_setup() != TRUE) {
        return 3;
    }
    if (ctx->is_gui_thread(FALSE) != TRUE) {
        return 4;
    }

    // Verify the initialized queue can receive and retrieve a posted thread message.
    DWORD tid = GetCurrentThreadId();
    if (!ctx->post_thread_msg(tid, WM_USER + 19, 0x1234, 0x5678)) {
        return 5;
    }
    MSG msg;
    memset(&msg, 0, sizeof(msg));
    if (!ctx->peek_msg(&msg, NULL, 0, 0, PM_REMOVE)) {
        return 6;
    }
    if (msg.message != WM_USER + 19 || msg.wParam != 0x1234 || msg.lParam != 0x5678) {
        return 7;
    }

    ctx->ok = 1;
    return 0;
}

int main(void) {
    HMODULE u32 = LoadLibraryA("user32.dll");
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(u32 && gdi && adv);
    HMODULE nt = LoadLibraryA("win32u.dll");
    CHECK(nt && is_port_builtin(nt));
    BIND(nt, NtUserLockWindowStation, WinStaBoolFn);
    BIND(nt, NtUserUnlockWindowStation, WinStaBoolFn);
    BIND(nt, NtUserRegisterCloakedNotification, RegCloakFn);

    // Bind the 13 newly implemented user32.dll named exports.
    BIND(u32, DrawFrame, DrawFrameFn);
    BIND(u32, GetInputDesktop, GetInputDesktopFn);
    BIND(u32, LockWindowStation, WinStaBoolFn);
    BIND(u32, UnlockWindowStation, WinStaBoolFn);
    BIND(u32, MenuWindowProcA, MenuWndProcFn);
    BIND(u32, MenuWindowProcW, MenuWndProcFn);
    BIND(u32, SuppressWindowDisplayChange, SuppressDispFn);
    BIND(u32, IsWindowDisplayChangeSuppressed, HwndBoolFn);
    BIND(u32, RegisterForTooltipDismissNotification, TooltipDismissFn);
    BIND(u32, RegisterCloakedNotification, RegCloakFn);
    BIND(u32, SetCursorContents, SetCursorContentsFn);
    BIND(u32, ClientThreadSetup, VoidBoolFn);
    BIND(u32, UpdatePerUserSystemParameters, UpdatePerUserFn);

    // Verify fixed Wine 12 named ordinals resolve to the exact same exports.
    CHECK((void *)GetProcAddress(u32, MAKEINTRESOURCEA(2666)) == (void *)RegisterForTooltipDismissNotification);
    CHECK((void *)GetProcAddress(u32, MAKEINTRESOURCEA(2682)) == (void *)RegisterCloakedNotification);
    CHECK((void *)GetProcAddress(u32, MAKEINTRESOURCEA(2684)) == (void *)SuppressWindowDisplayChange);
    CHECK((void *)GetProcAddress(u32, MAKEINTRESOURCEA(2685)) == (void *)IsWindowDisplayChangeSuppressed);

    // Bind supporting user32 / gdi32 / advapi32 routines.
    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, GetWindowRect, GetWinRectFn);
    BIND(u32, GetUserObjectInformationW, GetUserObjInfoWFn);
    BIND(u32, GetProcessWindowStation, GetProcWinStaFn);
    BIND(u32, CreateWindowStationW, CreateWinStaWFn);
    BIND(u32, CloseWindowStation, CloseWinStaFn);
    BIND(u32, GetThreadDesktop, GetThreadDeskFn);
    BIND(u32, CreatePopupMenu, CreatePopupMenuFn);
    BIND(u32, DestroyMenu, DestroyMenuFn);
    BIND(u32, GetSysColor, GetSysColorFn);
    BIND(u32, SetSysColors, SetSysColorsFn);
    BIND(u32, ChangeDisplaySettingsW, ChangeDispWFn);
    BIND(u32, CreateIconIndirect, CreateIconIndFn);
    BIND(u32, GetIconInfo, GetIconInfoFn);
    BIND(u32, DestroyIcon, DestroyIconFn);
    BIND(u32, IsGUIThread, IsGuiThreadFn);
    BIND(u32, PostThreadMessageW, PostThreadMsgWFn);
    BIND(u32, PeekMessageW, PeekMsgWFn);
    BIND(u32, SystemParametersInfoW, SpiWFn);

    BIND(gdi, CreateCompatibleDC, CreateCompatDcFn);
    BIND(gdi, CreateCompatibleBitmap, CreateCompatBmpFn);
    BIND(gdi, CreateBitmap, CreateBitmapFn);
    BIND(gdi, CreateSolidBrush, CreateSolidBrushFn);
    BIND(gdi, SelectObject, SelectObjFn);
    BIND(gdi, GetCurrentObject, GetCurObjFn);
    BIND(gdi, PatBlt, PatBltFn);
    BIND(gdi, GetPixel, GetPixelFn);
    BIND(gdi, DeleteObject, DeleteObjFn);
    BIND(gdi, DeleteDC, DeleteDcFn);

    BIND(adv, RegCreateKeyExW, RegCreateKeyExWFn);
    BIND(adv, RegSetValueExW, RegSetValueExWFn);
    BIND(adv, RegDeleteValueW, RegDeleteValueWFn);
    BIND(adv, RegCloseKey, RegCloseKeyFn);

    g_def_proc = DefWindowProcW;

    // 1. DrawFrame: negative checks, unaligned RECT, PATCOPY, PATINVERT, hatch.
    {
        HDC dc = CreateCompatibleDC(NULL);
        CHECK(dc != NULL);
        HBITMAP bmp = CreateCompatibleBitmap(dc, 32, 32);
        CHECK(bmp != NULL);
        HGDIOBJ old_bmp = SelectObject(dc, bmp);
        HBRUSH sentinel = CreateSolidBrush(RGB(0x33, 0x22, 0x11));
        CHECK(sentinel != NULL);
        HGDIOBJ old_br = SelectObject(dc, sentinel);

        CHECK(PatBlt(dc, 0, 0, 32, 32, WHITENESS));

        RECT rc = { 4, 4, 24, 24 };
        RECT empty = { 8, 8, 8, 16 };
        CHECK(!DrawFrame(NULL, &rc, 2, 0));
        CHECK(!DrawFrame(dc, NULL, 2, 0));
        CHECK(!DrawFrame(dc, &empty, 2, 0));

        // Unaligned RECT with type = 6 << 3 (black solid brush, PATCOPY).
        unsigned char raw_rc[sizeof(RECT) + 4];
        memset(raw_rc, 0, sizeof(raw_rc));
        memcpy(raw_rc + 1, &rc, sizeof(RECT));
        CHECK(DrawFrame(dc, (const RECT *)(raw_rc + 1), 2, 6u << 3));
        CHECK(GetCurrentObject(dc, OBJ_BRUSH) == (HGDIOBJ)sentinel);
        CHECK(GetPixel(dc, 4, 4) == RGB(0, 0, 0));
        CHECK(GetPixel(dc, 23, 23) == RGB(0, 0, 0));
        CHECK(GetPixel(dc, 5, 12) == RGB(0, 0, 0));
        CHECK(GetPixel(dc, 22, 12) == RGB(0, 0, 0));
        CHECK(GetPixel(dc, 12, 12) == RGB(255, 255, 255));

        // PATINVERT with white brush (index 5 -> white) toggles and restores border.
        CHECK(DrawFrame(dc, &rc, 2, (5u << 3) | 4u));
        CHECK(GetPixel(dc, 4, 4) == RGB(255, 255, 255));
        CHECK(DrawFrame(dc, &rc, 2, (5u << 3) | 4u));
        CHECK(GetPixel(dc, 4, 4) == RGB(0, 0, 0));

        // Checkerboard hatch pattern (index 31 -> FrameBrushes[12]).
        RECT hrc = { 8, 8, 20, 20 };
        CHECK(DrawFrame(dc, &hrc, 2, 31u << 3));
        CHECK(GetPixel(dc, 8, 8) != GetPixel(dc, 9, 8));

        SelectObject(dc, old_br);
        DeleteObject(sentinel);
        SelectObject(dc, old_bmp);
        DeleteObject(bmp);
        DeleteDC(dc);
    }

    // 2. GetInputDesktop + LockWindowStation / UnlockWindowStation.
    {
        HDESK desk = GetInputDesktop();
        CHECK(desk != NULL);
        CHECK(desk == GetThreadDesktop(GetCurrentThreadId()));

        WCHAR desk_name[64];
        DWORD needed = 0;
        memset(desk_name, 0, sizeof(desk_name));
        CHECK(GetUserObjectInformationW(desk, UOI_NAME, desk_name, sizeof(desk_name), &needed));
        CHECK(wcscmp(desk_name, L"Default") == 0);

        SetLastError(0);
        CHECK(!LockWindowStation(NULL) && GetLastError() == ERROR_INVALID_HANDLE);
        SetLastError(0);
        CHECK(!LockWindowStation((HWINSTA)desk) && GetLastError() == ERROR_INVALID_HANDLE);
        SetLastError(0);
        CHECK(!UnlockWindowStation((HWINSTA)desk) && GetLastError() == ERROR_INVALID_HANDLE);

        HWINSTA proc_sta = GetProcessWindowStation();
        CHECK(proc_sta != NULL);
        CHECK(LockWindowStation(proc_sta));
        CHECK(!SwitchDesktop(desk) && GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(UnlockWindowStation(proc_sta));
        CHECK(SwitchDesktop(desk));
        CHECK(NtUserLockWindowStation(proc_sta));
        CHECK(!SwitchDesktop(desk) && GetLastError() == ERROR_ACCESS_DENIED);
        CHECK(NtUserUnlockWindowStation(proc_sta) && SwitchDesktop(desk));

        HWINSTA custom = CreateWindowStationW(L"zero_usermore_sta", 0, 0x000F037Fu, NULL);
        CHECK(custom != NULL);
        CHECK(LockWindowStation(custom));
        CHECK(UnlockWindowStation(custom));
        CHECK(CloseWindowStation(custom));
        SetLastError(0);
        CHECK(!LockWindowStation(custom) && GetLastError() == ERROR_INVALID_HANDLE);
    }

    // Create test window for MenuWindowProc, display suppression, tooltip, cloak, and SPI tests.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = host_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = L"ZeroUserMoreHostClass";
    CHECK(RegisterClassExW(&wc) != 0);

    HWND hwnd = CreateWindowExW(
        0, wc.lpszClassName, L"InitialTitle", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        40, 50, 240, 160, NULL, NULL, hinst, NULL
    );
    CHECK(hwnd != NULL);

    // 3. MenuWindowProcA & MenuWindowProcW.
    {
        SetLastError(0);
        CHECK(MenuWindowProcW(NULL, 0, MN_GETHMENU_MSG, 0, 0) == 0);
        CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        HMENU menu = CreatePopupMenu();
        CHECK(menu != NULL);

        CHECK(MenuWindowProcW(hwnd, 0, MN_GETHMENU_MSG, 0, 0) == 0);
        CHECK(MenuWindowProcW(hwnd, (ULONG_PTR)menu, MN_GETHMENU_MSG, 0, 0) == (LRESULT)menu);
        CHECK(MenuWindowProcW(hwnd, 0, MN_SETHMENU_MSG, (WPARAM)menu, 0) == 0);
        CHECK(MenuWindowProcW(hwnd, 0, MN_GETHMENU_MSG, 0, 0) == (LRESULT)menu);
        CHECK(MenuWindowProcA(hwnd, 0, MM_GETMENUHANDLE_MSG, 0, 0) == (LRESULT)menu);

        CHECK(MenuWindowProcW(hwnd, 0, WM_MOUSEACTIVATE_MSG, 0, 0) == MA_NOACTIVATE);
        CHECK(MenuWindowProcA(hwnd, 0, WM_MOUSEACTIVATE_MSG, 0, 0) == MA_NOACTIVATE);

        // WM_ERASEBKGND paints COLOR_MENU into a DIB DC.
        HDC mdc = CreateCompatibleDC(NULL);
        HBITMAP mbmp = CreateCompatibleBitmap(mdc, 64, 64);
        HGDIOBJ old = SelectObject(mdc, mbmp);
        CHECK(MenuWindowProcW(hwnd, 0, WM_ERASEBKGND_MSG, (WPARAM)mdc, 0) == 1);
        CHECK(GetPixel(mdc, 2, 2) == GetSysColor(COLOR_MENU));
        SelectObject(mdc, old);
        DeleteObject(mbmp);
        DeleteDC(mdc);

        // WM_NCHITTEST inside vs outside window bounds.
        RECT wrc;
        CHECK(GetWindowRect(hwnd, &wrc));
        LPARAM inside = (LPARAM)(((DWORD)(WORD)(wrc.top + 5) << 16) | (DWORD)(WORD)(wrc.left + 5));
        LPARAM outside = (LPARAM)(((DWORD)(WORD)(wrc.bottom + 50) << 16) | (DWORD)(WORD)(wrc.right + 50));
        CHECK(MenuWindowProcW(hwnd, 0, WM_NCHITTEST_MSG, 0, inside) == HTCLIENT);
        CHECK(MenuWindowProcW(hwnd, 0, WM_NCHITTEST_MSG, 0, outside) == HTNOWHERE);

        // ANSI WM_SETTEXT via MenuWindowProcA read back as UTF-16 via MenuWindowProcW.
        CHECK(MenuWindowProcA(hwnd, 0, WM_SETTEXT_MSG, 0, (LPARAM)"PopupA") == TRUE);
        WCHAR wbuf[32];
        memset(wbuf, 0, sizeof(wbuf));
        CHECK(MenuWindowProcW(hwnd, 0, WM_GETTEXT_MSG, 32, (LPARAM)wbuf) == 6);
        CHECK(wcscmp(wbuf, L"PopupA") == 0);

        // WM_DESTROY detaches menu handle.
        CHECK(MenuWindowProcW(hwnd, 0, WM_DESTROY_MSG, 0, 0) == 0);
        CHECK(MenuWindowProcW(hwnd, 0, MN_GETHMENU_MSG, 0, 0) == 0);
        CHECK(DestroyMenu(menu));
    }

    // 4. SuppressWindowDisplayChange & IsWindowDisplayChangeSuppressed.
    {
        SetLastError(0);
        CHECK(!SuppressWindowDisplayChange(NULL, TRUE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
        SetLastError(0);
        CHECK(!IsWindowDisplayChangeSuppressed(NULL) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

        CHECK(!IsWindowDisplayChangeSuppressed(hwnd));
        CHECK(SuppressWindowDisplayChange(hwnd, TRUE));
        CHECK(IsWindowDisplayChangeSuppressed(hwnd));

        g_disp_change_count = 0;
        CHECK(ChangeDisplaySettingsW(NULL, 0) == DISP_CHANGE_SUCCESSFUL);
        CHECK(g_disp_change_count == 0);

        CHECK(SuppressWindowDisplayChange(hwnd, FALSE));
        CHECK(!IsWindowDisplayChangeSuppressed(hwnd));
        CHECK(ChangeDisplaySettingsW(NULL, 0) == DISP_CHANGE_SUCCESSFUL);
        CHECK(g_disp_change_count == 1);
    }

    // 5. RegisterForTooltipDismissNotification.
    {
        SetLastError(0);
        CHECK(!RegisterForTooltipDismissNotification(NULL, 0) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
        SetLastError(0);
        CHECK(!RegisterForTooltipDismissNotification(hwnd, 7) && GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(!RegisterForTooltipDismissNotification(hwnd, 0));
        CHECK(RegisterForTooltipDismissNotification(hwnd, 1));
        CHECK(RegisterForTooltipDismissNotification(hwnd, 2));
    }

    // 6. RegisterCloakedNotification + ClientThreadSetup on a worker thread.
    {
        SetLastError(0);
        CHECK(!RegisterCloakedNotification(NULL, TRUE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
        CHECK(RegisterCloakedNotification(hwnd, TRUE));
        CHECK(RegisterCloakedNotification(hwnd, FALSE));
        CHECK(NtUserRegisterCloakedNotification(hwnd, TRUE));
        CHECK(NtUserRegisterCloakedNotification(hwnd, FALSE));

        WorkerCtx wctx;
        wctx.main_hwnd = hwnd;
        wctx.reg_cloak = RegisterCloakedNotification;
        wctx.client_setup = ClientThreadSetup;
        wctx.is_gui_thread = IsGUIThread;
        wctx.post_thread_msg = PostThreadMessageW;
        wctx.peek_msg = PeekMessageW;
        wctx.ok = 0;

        HANDLE th = CreateThread(NULL, 0, worker_thread_proc, &wctx, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
        CloseHandle(th);
        CHECK(wctx.ok == 1);
    }

    // 7. SetCursorContents with unaligned ICONINFO.
    {
        HDC cdc = CreateCompatibleDC(NULL);
        HBITMAP mask1 = CreateBitmap(8, 8, 1, 1, NULL);
        HBITMAP color1 = CreateCompatibleBitmap(cdc, 8, 8);
        ICONINFO ii1;
        ii1.fIcon = FALSE;
        ii1.xHotspot = 1;
        ii1.yHotspot = 2;
        ii1.hbmMask = mask1;
        ii1.hbmColor = color1;
        HCURSOR hcur = CreateIconIndirect(&ii1);
        CHECK(hcur != NULL);

        HBITMAP mask2 = CreateBitmap(8, 8, 1, 1, NULL);
        HBITMAP color2 = CreateCompatibleBitmap(cdc, 8, 8);
        ICONINFO ii2;
        ii2.fIcon = FALSE;
        ii2.xHotspot = 6;
        ii2.yHotspot = 7;
        ii2.hbmMask = mask2;
        ii2.hbmColor = color2;

        SetLastError(0);
        CHECK(!SetCursorContents(NULL, &ii2) && GetLastError() == ERROR_INVALID_CURSOR_HANDLE);
        SetLastError(0);
        CHECK(!SetCursorContents(hcur, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);

        unsigned char raw_ii[sizeof(ICONINFO) + 4];
        memset(raw_ii, 0, sizeof(raw_ii));
        memcpy(raw_ii + 1, &ii2, sizeof(ICONINFO));
        CHECK(SetCursorContents(hcur, (const ICONINFO *)(raw_ii + 1)));

        ICONINFO got;
        memset(&got, 0, sizeof(got));
        CHECK(GetIconInfo((HICON)hcur, &got));
        CHECK(got.fIcon == FALSE && got.xHotspot == 6 && got.yHotspot == 7);
        if (got.hbmMask) DeleteObject(got.hbmMask);
        if (got.hbmColor) DeleteObject(got.hbmColor);

        DestroyIcon((HICON)hcur);
        DeleteObject(mask1);
        DeleteObject(color1);
        DeleteObject(mask2);
        DeleteObject(color2);
        DeleteDC(cdc);
    }

    // 8. UpdatePerUserSystemParameters: reloads HKCU\Control Panel\{Desktop,Colors} + broadcasts WM_SETTINGCHANGE.
    {
        UINT prev_lines = 0;
        CHECK(SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &prev_lines, 0));
        COLORREF prev_menu_col = GetSysColor(COLOR_MENU);

        HKEY hk_desk = NULL;
        HKEY hk_col = NULL;
        CHECK(RegCreateKeyExW(HKEY_CURRENT_USER, L"Control Panel\\Desktop", 0, NULL, 0, KEY_WRITE | KEY_READ, NULL, &hk_desk, NULL) == ERROR_SUCCESS);
        CHECK(RegCreateKeyExW(HKEY_CURRENT_USER, L"Control Panel\\Colors", 0, NULL, 0, KEY_WRITE | KEY_READ, NULL, &hk_col, NULL) == ERROR_SUCCESS);

        const WCHAR lines_val[] = L"9";
        const WCHAR color_val[] = L"18 52 86";
        CHECK(RegSetValueExW(hk_desk, L"WheelScrollLines", 0, REG_SZ, (const BYTE *)lines_val, sizeof(lines_val)) == ERROR_SUCCESS);
        CHECK(RegSetValueExW(hk_col, L"Menu", 0, REG_SZ, (const BYTE *)color_val, sizeof(color_val)) == ERROR_SUCCESS);

        g_setting_change_count = 0;
        CHECK(UpdatePerUserSystemParameters(0, TRUE));

        UINT new_lines = 0;
        CHECK(SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &new_lines, 0));
        CHECK(new_lines == 9);
        CHECK(GetSysColor(COLOR_MENU) == RGB(18, 52, 86));
        CHECK(g_setting_change_count >= 1);

        CHECK(UpdatePerUserSystemParameters(0, FALSE));

        // Restore registry & system state.
        RegDeleteValueW(hk_desk, L"WheelScrollLines");
        RegDeleteValueW(hk_col, L"Menu");
        RegCloseKey(hk_desk);
        RegCloseKey(hk_col);
        SystemParametersInfoW(SPI_SETWHEELSCROLLLINES, prev_lines, NULL, 0);
        int cidx = COLOR_MENU;
        SetSysColors(1, &cidx, &prev_menu_col);
    }

    CHECK(DestroyWindow(hwnd));
    CHECK(UnregisterClassW(wc.lpszClassName, hinst));

    puts("PASS zero_usermore");
    return 0;
}
