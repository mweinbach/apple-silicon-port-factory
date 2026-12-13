/* Win64 USER32 acquisition, invalidation and caption hit-test regression. */
#undef _WIN32_WINNT
#include "check.h"
#ifndef DCX_USESTYLE
#define DCX_USESTYLE 0x00010000
#endif
#define LOAD(mod, proc)                                                        \
    __typeof__(&proc) p##proc = (__typeof__(&proc))GetProcAddress(mod, #proc); \
    CHECK(p##proc)
static LRESULT(WINAPI *defwnd)(HWND, UINT, WPARAM, LPARAM);
static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    return defwnd(h, m, w, l);
}

int main(void) {
    HMODULE u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll");
    HMODULE theme = LoadLibraryW(L"uxtheme.dll");
    CHECK(u && g && theme);
    LOAD(u, RegisterClassW);
    LOAD(u, UnregisterClassW);
    LOAD(u, CreateWindowExW);
    LOAD(u, DestroyWindow);
    LOAD(u, DefWindowProcW);
    LOAD(u, GetWindowRect);
    LOAD(u, GetDC);
    LOAD(u, GetDCEx);
    LOAD(u, ReleaseDC);
    LOAD(u, WindowFromDC);
    LOAD(u, RedrawWindow);
    LOAD(u, PeekMessageW);
    LOAD(u, InvalidateRect);
    LOAD(u, ValidateRgn);
    LOAD(u, GetUpdateRgn);
    LOAD(u, GetUpdateRect);
    LOAD(u, SetWindowPos);
    LOAD(u, PrintWindow);
    LOAD(u, ClientToScreen);
    LOAD(g, CreateRectRgn);
    LOAD(g, GetRgnBox);
    LOAD(g, GetClipBox);
    LOAD(g, PtVisible);
    LOAD(g, DeleteObject);
    LOAD(g, SaveDC);
    LOAD(g, RestoreDC);
    LOAD(g, PtInRegion);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateCompatibleBitmap);
    LOAD(g, SelectObject);
    LOAD(g, DeleteDC);
    LOAD(g, GetPixel);
    LOAD(g, SetPixel);
    typedef HRESULT(WINAPI * theme_attr)(HWND, int, const void *, DWORD);
    theme_attr attribute = (theme_attr)GetProcAddress(theme, "SetWindowThemeAttribute");
    CHECK(attribute);
    defwnd = pDefWindowProcW;
    WNDCLASSW wc = {0};
    wc.lpfnWndProc = proc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"WindowDCGuest";
    CHECK(pRegisterClassW(&wc));
    HWND root = pCreateWindowExW(0, wc.lpszClassName, L"", WS_VISIBLE | WS_POPUP | WS_CLIPCHILDREN, 12, 13,
                                 460, 310, NULL, NULL, wc.hInstance, NULL);
    CHECK(root);
    HWND child = pCreateWindowExW(0, wc.lpszClassName, L"", WS_VISIBLE | WS_CHILD | WS_CLIPCHILDREN, 0, 0,
                                  200, 100, root, NULL, wc.hInstance, NULL);
    CHECK(child && pValidateRgn(root, NULL) && pValidateRgn(child, NULL));
    MSG msg;
    CHECK(pRedrawWindow(child, NULL, NULL, RDW_INTERNALPAINT | RDW_NOCHILDREN));
    CHECK(!pGetUpdateRect(child, NULL, FALSE));
    CHECK(pPeekMessageW(&msg, child, WM_PAINT, WM_PAINT, PM_NOREMOVE));
    CHECK(pPeekMessageW(&msg, child, WM_PAINT, WM_PAINT, PM_REMOVE));
    CHECK(!pPeekMessageW(&msg, child, WM_PAINT, WM_PAINT, PM_REMOVE));

    POINT origin = {0, 0};
    CHECK(pClientToScreen(child, &origin));
    HRGN clip = pCreateRectRgn(origin.x + 5, origin.y + 3, origin.x + 45, origin.y + 40);
    HDC hdc = pGetDCEx(child, clip, DCX_INTERSECTRGN | DCX_USESTYLE);
    RECT r = {0};
    CHECK(hdc && pWindowFromDC(hdc) == child);
    CHECK(pGetRgnBox(clip, &r) == SIMPLEREGION);
    CHECK(pGetClipBox(hdc, &r) == SIMPLEREGION && r.left == 5 && r.right == 45);
    CHECK(pPtVisible(hdc, 25, 20) && !pPtVisible(hdc, 4, 5));
    CHECK(pSaveDC(hdc) > 0 && pRestoreDC(hdc, -1));
    CHECK(!pPtVisible(hdc, 4, 5));

    RECT dirty = {15, 15, 40, 40};
    CHECK(pInvalidateRect(child, &dirty, FALSE));
    CHECK(pSetWindowPos(child, NULL, 30, 20, 0, 0, SWP_NOZORDER | SWP_NOSIZE | SWP_NOACTIVATE));
    CHECK(pGetClipBox(hdc, &r) == SIMPLEREGION && r.left == 0 && r.right == 15);
    CHECK(pReleaseDC(root, hdc) && !pWindowFromDC(hdc));
    CHECK(pGetRgnBox(clip, &r) == ERROR && !pReleaseDC(child, hdc));
    HRGN area = pCreateRectRgn(0, 0, 0, 0);
    CHECK(pGetUpdateRgn(root, area, FALSE) == COMPLEXREGION);
    CHECK(pPtInRegion(area, 1, 80) && pPtInRegion(area, 140, 5));
    CHECK(pPtInRegion(area, 46, 36) && !pPtInRegion(area, 71, 63));
    CHECK(pDeleteObject(area));
    CHECK(pGetUpdateRect(child, &r, FALSE) && r.left == 15 && r.right == 40);
    CHECK(
        pSetWindowPos(child, NULL, 0, 0, 25, 24, SWP_NOZORDER | SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOREDRAW));
    CHECK(pGetUpdateRect(child, &r, FALSE) && r.left == 15 && r.right == 25 && r.bottom == 24);

    HWND cap = pCreateWindowExW(0, wc.lpszClassName, L"", WS_VISIBLE | WS_CHILD | WS_CAPTION | WS_SYSMENU, 20,
                                140, 320, 120, root, NULL, wc.hInstance, NULL);
    CHECK(cap && pGetWindowRect(cap, &r));
    LPARAM pt = MAKELPARAM(r.left + 3, r.top + 8);
    CHECK(pDefWindowProcW(cap, WM_NCHITTEST, 0, pt) == HTSYSMENU);
    DWORD opts[2] = {4, 4};
    CHECK(attribute(cap, 1, opts, sizeof(opts)) == S_OK);
    CHECK(pDefWindowProcW(cap, WM_NCHITTEST, 0, pt) == HTCAPTION);
    CHECK(pDefWindowProcW(cap, WM_NCHITTEST, 0, MAKELPARAM(r.right - 4, r.top + 8)) == HTCLOSE);
    hdc = pGetDC(cap);
    HDC mem = pCreateCompatibleDC(hdc);
    HBITMAP bitmap = pCreateCompatibleBitmap(hdc, 320, 120);
    HGDIOBJ old = pSelectObject(mem, bitmap);
    CHECK(hdc && mem && bitmap && old);
    CHECK(pSetPixel(mem, 160, 8, 0x1188ff) == 0x1188ff);
    CHECK(pPrintWindow(cap, mem, 0));
    COLORREF pixel = pGetPixel(mem, 160, 8);
    CHECK(pixel != CLR_INVALID && pixel != 0x1188ff && pixel != 0);
    CHECK(pSelectObject(mem, old) == bitmap && pDeleteObject(bitmap) && pDeleteDC(mem));
    CHECK(pReleaseDC(cap, hdc));
    CHECK(pDestroyWindow(root) && pUnregisterClassW(wc.lpszClassName, wc.hInstance));
    puts("window_dc OK");
    puts("PASS user32_dc");
    return 0;
}
