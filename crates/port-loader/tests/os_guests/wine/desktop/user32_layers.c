/* Win64 guest checks for USER32's virtual desktop, layered windows and layout. */
#undef _WIN32_WINNT
#include "check.h"

#define LOAD(mod, proc)                                                        \
    __typeof__(&proc) p##proc = (__typeof__(&proc))GetProcAddress(mod, #proc); \
    CHECK(p##proc != NULL)
#define PRIVATE(proc, type)                        \
    type p##proc = (type)GetProcAddress(u, #proc); \
    CHECK(p##proc != NULL)
typedef HWND(WINAPI *manager_fn)(HWND);
typedef HWND(WINAPI *manager_getter)(void);
typedef BOOL(WINAPI *setshell_fn)(HWND);
typedef BOOL(WINAPI *setshellex_fn)(HWND, HWND);
typedef UINT(WINAPI *getpos_fn)(HWND, RECT *, POINT *);
typedef void(WINAPI *setpos_fn)(HWND, UINT, const RECT *, const POINT *);
typedef WORD(WINAPI *layout_fn)(HWND, UINT);
typedef HICON(WINAPI *internalicon_fn)(HWND, UINT);
static LRESULT(WINAPI *defwnd)(HWND, UINT, WPARAM, LPARAM);
static LRESULT CALLBACK probe_wndproc(HWND h, UINT msg, WPARAM wp, LPARAM lp) {
    return defwnd(h, msg, wp, lp);
}

int main(void) {
    HMODULE u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll");
    CHECK(u && g);
    LOAD(u, RegisterClassW);
    LOAD(u, UnregisterClassW);
    LOAD(u, CreateWindowExW);
    LOAD(u, DestroyWindow);
    LOAD(u, DefWindowProcW);
    LOAD(u, GetWindowRect);
    LOAD(u, SetLayeredWindowAttributes);
    LOAD(u, GetLayeredWindowAttributes);
    LOAD(u, UpdateLayeredWindow);
    LOAD(u, UpdateLayeredWindowIndirect);
    LOAD(u, PrintWindow);
    LOAD(u, ClientToScreen);
    LOAD(u, WindowFromPoint);
    LOAD(u, GetWindowLongW);
    LOAD(u, SetWindowLongW);
    LOAD(u, GetShellWindow);
    LOAD(u, PaintDesktop);
    LOAD(u, GetSysColor);
    LOAD(u, IsWindowVisible);
    LOAD(u, AnyPopup);
    LOAD(u, ShowOwnedPopups);
    LOAD(u, OpenIcon);
    LOAD(u, IsIconic);
    LOAD(u, GetTitleBarInfo);
    LOAD(u, ShowWindow);
    LOAD(u, ArrangeIconicWindows);
    LOAD(u, CascadeWindows);
    LOAD(u, TileWindows);
    LOAD(u, SwitchToThisWindow);
    LOAD(u, LogicalToPhysicalPointForPerMonitorDPI);
    LOAD(u, PhysicalToLogicalPointForPerMonitorDPI);
    LOAD(u, CreateIcon);
    LOAD(u, DestroyIcon);
    LOAD(u, SendMessageW);
    LOAD(u, ExcludeUpdateRgn);
    LOAD(u, ScrollWindow);
    LOAD(u, GetDC);
    LOAD(u, ReleaseDC);
    LOAD(u, ValidateRect);
    LOAD(u, InvalidateRect);
    LOAD(g, PtVisible);
    LOAD(g, CreateDIBSection);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateCompatibleBitmap);
    LOAD(g, SelectObject);
    LOAD(g, DeleteDC);
    LOAD(g, DeleteObject);
    LOAD(g, SetPixel);
    LOAD(g, GetPixel);
    PRIVATE(SetProgmanWindow, manager_fn);
    PRIVATE(SetTaskmanWindow, manager_fn);
    PRIVATE(GetProgmanWindow, manager_getter);
    PRIVATE(GetTaskmanWindow, manager_getter);
    PRIVATE(SetShellWindow, setshell_fn);
    PRIVATE(SetShellWindowEx, setshellex_fn);
    PRIVATE(GetInternalWindowPos, getpos_fn);
    PRIVATE(SetInternalWindowPos, setpos_fn);
    PRIVATE(CascadeChildWindows, layout_fn);
    PRIVATE(TileChildWindows, layout_fn);
    PRIVATE(InternalGetWindowIcon, internalicon_fn);
    defwnd = pDefWindowProcW;
    WNDCLASSW cls = {0};
    cls.hInstance = GetModuleHandleW(NULL);
    cls.lpfnWndProc = probe_wndproc;
    cls.lpszClassName = L"WindowLayersGuest";
    CHECK(pRegisterClassW(&cls));
    HWND root = pCreateWindowExW(0, cls.lpszClassName, L"host", WS_POPUP | WS_VISIBLE, 10, 20, 460, 320, NULL,
                                 NULL, cls.hInstance, NULL);
    CHECK(root);
    HWND pop = pCreateWindowExW(0, cls.lpszClassName, L"pop", WS_POPUP | WS_VISIBLE, 15, 25, 100, 80, root,
                                NULL, cls.hInstance, NULL);
    CHECK(pop && pAnyPopup());
    CHECK(pShowOwnedPopups(root, FALSE) && !pIsWindowVisible(pop));
    CHECK(pShowOwnedPopups(root, TRUE) && pIsWindowVisible(pop));
    CHECK(pDestroyWindow(pop));
    HWND h = pCreateWindowExW(WS_EX_LAYERED, cls.lpszClassName, L"layer", WS_CHILD | WS_VISIBLE, 0, 0, 12, 12,
                              root, NULL, cls.hInstance, NULL);
    CHECK(h);
    HDC src = pCreateCompatibleDC(NULL), dest = pCreateCompatibleDC(NULL);
    BITMAPINFO bmi = {0};
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = 3;
    bmi.bmiHeader.biHeight = -1;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    DWORD *pixels = NULL;
    HBITMAP bitmap = pCreateDIBSection(src, &bmi, DIB_RGB_COLORS, (void **)&pixels, NULL, 0);
    HBITMAP result = pCreateCompatibleBitmap(dest, 3, 1);
    CHECK(src && dest && bitmap && result && pixels);
    HGDIOBJ old_src = pSelectObject(src, bitmap), old_dest = pSelectObject(dest, result);
    CHECK(old_src && old_dest);
    pixels[0] = 0;
    pixels[1] = 0x80800000;
    pixels[2] = 0xff00ff00;
    SIZE size = {3, 1};
    POINT pos = {20, 30}, at = {0, 0};
    BLENDFUNCTION blend = {AC_SRC_OVER, 0, 255, AC_SRC_ALPHA};
    CHECK(!pUpdateLayeredWindow(root, NULL, &pos, &size, src, NULL, 0, &blend, ULW_ALPHA));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pUpdateLayeredWindow(h, NULL, &pos, &size, src, NULL, 0, &blend, ULW_ALPHA | ULW_EX_NORESIZE));
    CHECK(pUpdateLayeredWindow(h, NULL, &pos, &size, src, NULL, 0, &blend, ULW_ALPHA));
    CHECK(pClientToScreen(h, &at));
    CHECK(pWindowFromPoint(at) == root);
    at.x += 2;
    CHECK(pWindowFromPoint(at) == h);
    RECT dirty = {2, 0, 3, 1};
    UPDATELAYEREDWINDOWINFO info = {0};
    info.cbSize = sizeof(info);
    info.pptDst = &pos;
    info.psize = &size;
    info.hdcSrc = src;
    info.crKey = RGB(255, 0, 255);
    info.pblend = &blend;
    info.dwFlags = ULW_ALPHA | ULW_COLORKEY | ULW_EX_NORESIZE;
    info.prcDirty = &dirty;
    CHECK(sizeof(info) == 80);
    unsigned char bytes[82];
    memset(bytes, 0xa5, sizeof(bytes));
    memcpy(bytes + 1, &info, sizeof(info));
    size.cx = 4;
    CHECK(!pUpdateLayeredWindowIndirect(h, (UPDATELAYEREDWINDOWINFO *)(bytes + 1)));
    CHECK(GetLastError() == 1462);
    size.cx = 3;
    pixels[1] = 0xff111111;
    pixels[2] = 0xffff00ff;
    CHECK(pUpdateLayeredWindowIndirect(h, (UPDATELAYEREDWINDOWINFO *)(bytes + 1)));
    CHECK(bytes[0] == 0xa5 && bytes[81] == 0xa5);
    CHECK(pWindowFromPoint(at) == root);
    CHECK(pSelectObject(src, old_src) == bitmap);
    CHECK(pDeleteObject(bitmap) && pDeleteDC(src));
    for (int i = 0; i < 3; i++)
        CHECK(pSetPixel(dest, i, 0, 0xff0000) == 0xff0000);
    CHECK(pPrintWindow(h, dest, PW_CLIENTONLY));
    CHECK(pGetPixel(dest, 0, 0) == 0xff0000);
    CHECK(pGetPixel(dest, 1, 0) == 0x7f0080);
    CHECK(pGetPixel(dest, 2, 0) == 0xff0000);
    CHECK(!pGetLayeredWindowAttributes(h, NULL, NULL, NULL));
    CHECK(pSetLayeredWindowAttributes(h, 0x432100, 77, LWA_ALPHA | LWA_COLORKEY));
    BYTE alpha = 0;
    DWORD flags = 0;
    COLORREF key = 0;
    CHECK(pGetLayeredWindowAttributes(h, &key, &alpha, &flags));
    CHECK(key == 0x432100 && alpha == 77 && flags == (LWA_ALPHA | LWA_COLORKEY));
    CHECK(!pUpdateLayeredWindow(h, NULL, &pos, &size, dest, NULL, 0, NULL, ULW_OPAQUE));
    LONG ex = pGetWindowLongW(h, GWL_EXSTYLE);
    pSetWindowLongW(h, GWL_EXSTYLE, ex & ~WS_EX_LAYERED);
    CHECK(!pGetLayeredWindowAttributes(h, NULL, NULL, NULL));
    CHECK(pPaintDesktop(dest));
    CHECK(pGetPixel(dest, 0, 0) == pGetSysColor(COLOR_BACKGROUND));
    CHECK(pSelectObject(dest, old_dest) == result);
    CHECK(pDeleteObject(result) && pDeleteDC(dest));
    CHECK(pScrollWindow(h, 1, 0, NULL, NULL));
    CHECK(pDestroyWindow(h));

    HWND pair[2];
    for (int i = 0; i < 2; i++) {
        pair[i] = pCreateWindowExW(0, cls.lpszClassName, L"doc",
                                   WS_CHILD | WS_VISIBLE | WS_CAPTION | WS_THICKFRAME | WS_SYSMENU,
                                   10 + 5 * i, 15, 100, 80, root, NULL, cls.hInstance, NULL);
        CHECK(pair[i]);
    }
    TITLEBARINFO title = {0};
    title.cbSize = sizeof(title);
    CHECK(pGetTitleBarInfo(pair[0], &title));
    CHECK(title.rcTitleBar.bottom > title.rcTitleBar.top);
    RECT target = {20, 25, 160, 120}, got;
    POINT icon = {3, 5}, got_icon;
    pSetInternalWindowPos(pair[0], SW_SHOWMINIMIZED, &target, &icon);
    CHECK(pIsIconic(pair[0]));
    CHECK(pGetInternalWindowPos(pair[0], &got, &got_icon) == SW_SHOWMINIMIZED);
    CHECK(!memcmp(&target, &got, sizeof(RECT)));
    CHECK(got_icon.x == 3 && got_icon.y == 5);
    CHECK(pArrangeIconicWindows(root) == 1);
    CHECK(pOpenIcon(pair[0]));
    CHECK(!pIsIconic(pair[0]));
    pShowWindow(pair[0], SW_MINIMIZE);
    pSwitchToThisWindow(pair[0], TRUE);
    CHECK(!pIsIconic(pair[0]));
    CHECK(pTileWindows(root, MDITILE_VERTICAL, NULL, 2, pair) == 2);
    CHECK(pCascadeWindows(root, 0, NULL, 2, pair) == 2);
    CHECK(pTileChildWindows(root, MDITILE_HORIZONTAL) == 2);
    CHECK(pCascadeChildWindows(root, 0) == 2);
    CHECK(pGetWindowRect(pair[0], &got));
    POINT mapped = {got.left + 1, got.top + 1};
    CHECK(pLogicalToPhysicalPointForPerMonitorDPI(pair[0], &mapped));
    CHECK(pPhysicalToLogicalPointForPerMonitorDPI(pair[0], &mapped));
    CHECK(mapped.x == got.left + 1 && mapped.y == got.top + 1);
    BYTE mask[16 * 2] = {0}, rgba[16 * 16 * 4];
    memset(rgba, 0xff, sizeof(rgba));
    HICON big = pCreateIcon(NULL, 16, 16, 1, 32, mask, rgba);
    CHECK(big);
    pSendMessageW(pair[0], WM_SETICON, ICON_BIG, (LPARAM)big);
    HICON copy = pInternalGetWindowIcon(pair[0], ICON_BIG);
    CHECK(copy && copy != big);
    CHECK(pDestroyIcon(copy));
    CHECK(pSendMessageW(pair[0], WM_SETICON, ICON_BIG, 0) == (LRESULT)big);
    CHECK(pDestroyIcon(big));
    CHECK(pValidateRect(root, NULL));
    RECT rc = {2, 3, 20, 27};
    CHECK(pInvalidateRect(root, &rc, FALSE));
    HDC display = pGetDC(root);
    CHECK(display && pExcludeUpdateRgn(display, root) != ERROR);
    CHECK(!pPtVisible(display, 10, 10) && pPtVisible(display, 21, 28));
    CHECK(pReleaseDC(root, display));
    CHECK(!pGetShellWindow() && !pGetTaskmanWindow() && !pGetProgmanWindow());
    CHECK(pSetProgmanWindow(root) == root && pGetProgmanWindow() == root);
    CHECK(!pSetProgmanWindow(pair[0]) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pSetTaskmanWindow(pair[1]) == pair[1] && pGetTaskmanWindow() == pair[1]);
    CHECK(pSetShellWindowEx(root, pair[0]) && pGetShellWindow() == root);
    CHECK(!pSetShellWindow(root));
    CHECK(pDestroyWindow(root));
    CHECK(!pGetShellWindow() && !pGetTaskmanWindow() && !pGetProgmanWindow());
    CHECK(pUnregisterClassW(cls.lpszClassName, cls.hInstance));
    puts("window_layers OK");
    puts("PASS user32_layers");
    return 0;
}
