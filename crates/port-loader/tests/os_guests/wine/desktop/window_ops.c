/* Win64 guest ABI and behavior probe for runtime USER32 window operations. */
#undef _WIN32_WINNT
#include "check.h"

#define LOAD(mod, proc)                                                        \
    __typeof__(&proc) p##proc = (__typeof__(&proc))GetProcAddress(mod, #proc); \
    CHECK(p##proc != NULL)
static LRESULT(WINAPI *defwnd)(HWND, UINT, WPARAM, LPARAM);
static HDC(WINAPI *begin_paint)(HWND, PAINTSTRUCT *);
static BOOL(WINAPI *end_paint)(HWND, const PAINTSTRUCT *);
static COLORREF(WINAPI *pixel)(HDC, int, int, COLORREF);
static int paints, changing;
static LRESULT CALLBACK probe_wndproc(HWND h, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_WINDOWPOSCHANGING)
        changing++;
    if (msg == WM_PAINT) {
        PAINTSTRUCT ps;
        HDC dc = begin_paint(h, &ps);
        if (dc) {
            pixel(dc, 3, 4, RGB(30, 64, 180));
            end_paint(h, &ps);
            paints++;
        }
        return 0;
    }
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
    LOAD(u, GetClientRect);
    LOAD(u, BeginDeferWindowPos);
    LOAD(u, DeferWindowPos);
    LOAD(u, EndDeferWindowPos);
    LOAD(u, ChildWindowFromPoint);
    LOAD(u, ChildWindowFromPointEx);
    LOAD(u, RealChildWindowFromPoint);
    LOAD(u, WindowFromPhysicalPoint);
    LOAD(u, ClientToScreen);
    LOAD(u, SetWindowRgn);
    LOAD(u, GetWindowRgn);
    LOAD(u, GetWindowRgnBox);
    LOAD(u, ValidateRgn);
    LOAD(u, InvalidateRgn);
    LOAD(u, GetUpdateRgn);
    LOAD(u, GetUpdateRect);
    LOAD(u, BeginPaint);
    LOAD(u, EndPaint);
    LOAD(u, UpdateWindow);
    LOAD(u, InvalidateRect);
    LOAD(u, ScrollDC);
    LOAD(u, ScrollWindowEx);
    LOAD(u, PrintWindow);
    LOAD(u, GetDC);
    LOAD(u, LockWindowUpdate);
    LOAD(u, ReleaseDC);
    LOAD(g, CreateRectRgn);
    LOAD(g, PtInRegion);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateCompatibleBitmap);
    LOAD(g, SelectObject);
    LOAD(g, DeleteDC);
    LOAD(g, DeleteObject);
    LOAD(g, SetPixel);
    LOAD(g, GetPixel);
    typedef int(WINAPI * internal_text_fn)(HWND, WCHAR *, int);
    internal_text_fn internal = (internal_text_fn)GetProcAddress(u, "InternalGetWindowText");
    CHECK(internal);
    defwnd = pDefWindowProcW;
    begin_paint = pBeginPaint;
    end_paint = pEndPaint;
    pixel = pSetPixel;
    WNDCLASSW cls = {0};
    cls.hInstance = GetModuleHandleW(NULL);
    cls.lpfnWndProc = probe_wndproc;
    cls.lpszClassName = L"WindowOpsGuest";
    CHECK(pRegisterClassW(&cls));
    HWND root = pCreateWindowExW(0, cls.lpszClassName, L"example", WS_POPUP | WS_VISIBLE, 15, 18, 320, 200,
                                 NULL, NULL, cls.hInstance, NULL);
    CHECK(root);
    HWND child = pCreateWindowExW(0, cls.lpszClassName, L"sub", WS_CHILD | WS_VISIBLE, 12, 10, 70, 80, root,
                                  NULL, cls.hInstance, NULL);
    CHECK(child);
    CHECK(!pBeginDeferWindowPos(-1) && GetLastError() == ERROR_INVALID_PARAMETER);
    HDWP batch = pBeginDeferWindowPos(1);
    UINT flags = SWP_NOZORDER | SWP_NOACTIVATE;
    CHECK(batch);
    changing = 0;
    batch = pDeferWindowPos(batch, child, NULL, 40, 15, 0, 0, flags | SWP_NOSIZE);
    CHECK(batch);
    batch = pDeferWindowPos(batch, child, NULL, 0, 0, 55, 35, flags | SWP_NOMOVE);
    CHECK(batch && changing == 0);
    CHECK(pEndDeferWindowPos(batch) && changing == 1);
    CHECK(!pEndDeferWindowPos(batch) && GetLastError() == ERROR_INVALID_DWP_HANDLE);
    POINT pt = {42, 18};
    CHECK(pChildWindowFromPoint(root, pt) == child);
    CHECK(pChildWindowFromPointEx(root, pt, CWP_SKIPINVISIBLE | CWP_SKIPDISABLED) == child);
    CHECK(pRealChildWindowFromPoint(root, pt) == child);
    CHECK(pClientToScreen(root, &pt));
    CHECK(pWindowFromPhysicalPoint(pt) == child);
    RECT r;
    CHECK(pGetClientRect(child, &r) && r.right == 55 && r.bottom == 35);
    unsigned char bytes[20];
    memset(bytes, 0xa5, sizeof(bytes));
    CHECK(internal(root, (WCHAR *)(bytes + 1), 5) == 4);
    CHECK(memcmp(bytes + 1, L"exam", 10) == 0 && bytes[0] == 0xa5 && bytes[11] == 0xa5);
    HRGN shape = pCreateRectRgn(1, 1, 25, 20), a = pCreateRectRgn(0, 0, 10, 9);
    HRGN out = pCreateRectRgn(0, 0, 0, 0);
    CHECK(shape && a && out);
    CHECK(!pSetWindowRgn(NULL, shape, FALSE) && pPtInRegion(shape, 3, 4));
    CHECK(pSetWindowRgn(child, shape, TRUE));
    CHECK(pGetWindowRgn(child, out) == SIMPLEREGION && !pPtInRegion(out, 30, 17));
    CHECK(pGetWindowRgnBox(child, (RECT *)(bytes + 1)) == SIMPLEREGION);
    memcpy(&r, bytes + 1, sizeof(r));
    CHECK(r.left == 1 && r.top == 1 && r.right == 25 && r.bottom == 20 && bytes[17] == 0xa5);
    CHECK(pSetWindowRgn(child, NULL, TRUE));
    CHECK(pValidateRgn(child, NULL));
    CHECK(pInvalidateRgn(child, a, FALSE));
    RECT other = {20, 8, 39, 14};
    CHECK(pInvalidateRect(child, &other, FALSE));
    CHECK(pGetUpdateRgn(child, out, FALSE) == COMPLEXREGION);
    CHECK(pPtInRegion(out, 1, 1) && !pPtInRegion(out, 13, 8) && pPtInRegion(out, 24, 11));
    CHECK(pValidateRgn(child, a));
    CHECK(pGetUpdateRect(child, &r, FALSE) && r.left == 20 && r.right == 39);
    paints = 0;
    CHECK(pUpdateWindow(child) && paints == 1 && !pGetUpdateRect(child, NULL, FALSE));
    HDC dc = pGetDC(child);
    CHECK(dc && pSetPixel(dc, 2, 3, RGB(1, 2, 3)) == RGB(1, 2, 3));
    CHECK(pLockWindowUpdate(root) && !pLockWindowUpdate(child));
    CHECK(pSetPixel(dc, 2, 3, RGB(4, 5, 6)) == CLR_INVALID);
    CHECK(pLockWindowUpdate(NULL) && pGetPixel(dc, 2, 3) == RGB(1, 2, 3));
    CHECK(pValidateRgn(child, NULL));
    CHECK(pScrollWindowEx(child, 5, 0, NULL, NULL, out, &r, SW_INVALIDATE) != ERROR);
    CHECK(r.left == 0 && r.right == 5 && r.bottom == 35);
    CHECK(pGetPixel(dc, 7, 3) == RGB(1, 2, 3));
    HDC mem = pCreateCompatibleDC(dc);
    HBITMAP bitmap = pCreateCompatibleBitmap(dc, 55, 35);
    HGDIOBJ old = pSelectObject(mem, bitmap);
    CHECK(mem && bitmap && old);
    CHECK(pPrintWindow(child, mem, PW_CLIENTONLY));
    CHECK(pGetPixel(mem, 3, 4) == RGB(30, 64, 180));
    CHECK(pScrollDC(mem, 2, -1, NULL, NULL, out, &r));
    CHECK(pGetPixel(mem, 5, 3) == RGB(30, 64, 180));
    CHECK(pPtInRegion(out, 1, 1) && pPtInRegion(out, 9, 34) && !pPtInRegion(out, 3, 4));
    CHECK(pSelectObject(mem, old) == bitmap);
    CHECK(pDeleteObject(bitmap) && pDeleteDC(mem));
    CHECK(pReleaseDC(child, dc));
    CHECK(pDeleteObject(out) && pDeleteObject(a));
    CHECK(pDestroyWindow(root));
    CHECK(pUnregisterClassW(cls.lpszClassName, cls.hInstance));
    puts("window_ops OK");
    puts("PASS window_ops");
    return 0;
}
