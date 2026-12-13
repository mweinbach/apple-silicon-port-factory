/* Win64 shell events, first-show processing and live print redirection. */
#undef _WIN32_WINNT
#include "check.h"
#define LOAD(mod, proc)                                                        \
    __typeof__(&proc) p##proc = (__typeof__(&proc))GetProcAddress(mod, #proc); \
    CHECK(p##proc)
typedef BOOL(WINAPI *window_fn)(HWND);
typedef BOOL(WINAPI *startup_fn)(DWORD, DWORD);
static LRESULT(WINAPI *defwnd)(HWND, UINT, WPARAM, LPARAM);
static window_fn redirected;
static unsigned paints, printed;
static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_PAINT) {
        paints++;
        if (redirected(h))
            printed++;
    }
    return defwnd(h, m, w, l);
}

int main(void) {
    HMODULE u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll"), n = LoadLibraryW(L"win32u.dll");
    CHECK(u && g && n);
    LOAD(u, RegisterClassW);
    LOAD(u, UnregisterClassW);
    LOAD(u, CreateWindowExW);
    LOAD(u, DestroyWindow);
    LOAD(u, DefWindowProcW);
    LOAD(u, RegisterWindowMessageW);
    LOAD(u, SetWindowTextW);
    LOAD(u, IsWindowVisible);
    LOAD(u, ShowWindow);
    LOAD(u, PeekMessageW);
    LOAD(u, PrintWindow);
    LOAD(u, UpdateWindow);
    LOAD(u, GetWindowDC);
    LOAD(u, GetDC);
    LOAD(u, ReleaseDC);
    LOAD(u, WindowFromDC);
    LOAD(u, ClientToScreen);
    LOAD(u, GetWindowRect);
    LOAD(g, GetDCOrgEx);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateCompatibleBitmap);
    LOAD(g, SelectObject);
    LOAD(g, DeleteDC);
    LOAD(g, DeleteObject);
    LOAD(g, SetPixel);
    LOAD(g, GetPixel);
    window_fn add = (window_fn)GetProcAddress(u, "RegisterShellHookWindow");
    window_fn remove = (window_fn)GetProcAddress(u, "DeregisterShellHookWindow");
    redirected = (window_fn)GetProcAddress(u, "IsWindowRedirectedForPrint");
    startup_fn startup = (startup_fn)GetProcAddress(n, "NtUserModifyUserStartupInfoFlags");
    CHECK(add && remove && redirected && startup);
    defwnd = pDefWindowProcW;
    WNDCLASSW cls = {0};
    cls.lpfnWndProc = proc;
    cls.hInstance = GetModuleHandleW(NULL);
    cls.lpszClassName = L"WindowShellGuest";
    CHECK(pRegisterClassW(&cls));
    HWND root = pCreateWindowExW(0, cls.lpszClassName, L"", WS_POPUP | WS_VISIBLE, 6, 7, 420, 320, NULL, NULL,
                                 cls.hInstance, NULL);
    CHECK(root && !add(NULL) && add(root) && add(root));
    UINT hook = pRegisterWindowMessageW(L"SHELLHOOK");
    CHECK(hook >= 0xc000 && hook <= 0xffff);
    MSG event;
    CHECK(startup(1, 1));
    HWND child = pCreateWindowExW(0, cls.lpszClassName, L"", WS_CHILD | WS_VISIBLE, 5, 6, 50, 70, root, NULL,
                                  cls.hInstance, NULL);
    CHECK(child && !pPeekMessageW(&event, root, hook, hook, PM_REMOVE));
    HWND top = pCreateWindowExW(0, cls.lpszClassName, L"test", WS_POPUP | WS_CAPTION, 25, 31, 240, 150, NULL,
                                NULL, cls.hInstance, NULL);
    CHECK(top && pPeekMessageW(&event, root, hook, hook, PM_REMOVE));
    CHECK(event.wParam == 1 && (HWND)event.lParam == top); /* HSHELL_WINDOWCREATED */
    CHECK(!pPeekMessageW(&event, root, hook, hook, PM_REMOVE));
    CHECK(pSetWindowTextW(top, L"updated"));
    CHECK(pPeekMessageW(&event, root, hook, hook, PM_REMOVE));
    CHECK(event.wParam == 6 && (HWND)event.lParam == top); /* HSHELL_REDRAW */
    /* The runtime launches this probe with a zero wShowWindow field. */
    CHECK(!pShowWindow(top, SW_SHOW) && !pIsWindowVisible(top));
    CHECK(!pShowWindow(top, SW_SHOW) && pIsWindowVisible(top));
    CHECK(pPeekMessageW(&event, root, hook, hook, PM_REMOVE));
    CHECK(event.wParam == 4 && (HWND)event.lParam == top); /* HSHELL_WINDOWACTIVATED */
    CHECK(pUpdateWindow(top) && paints && printed == 0);
    HDC frame = pGetWindowDC(top), client = pGetDC(top);
    CHECK(frame && client && frame != client && pWindowFromDC(frame) == top);
    RECT r;
    POINT a = {0, 0}, b = {0, 0};
    CHECK(pGetWindowRect(top, &r) && pGetDCOrgEx(frame, &a) && pClientToScreen(top, &b));
    CHECK(a.x == r.left && a.y == r.top && b.y > a.y);
    CHECK(pSetPixel(client, 4, 7, 0x4455ff) == 0x4455ff);
    CHECK(pGetPixel(frame, b.x - a.x + 4, b.y - a.y + 7) == 0x4455ff);
    HDC dest = pCreateCompatibleDC(client);
    HBITMAP bitmap = pCreateCompatibleBitmap(client, 250, 160);
    HGDIOBJ old = pSelectObject(dest, bitmap);
    CHECK(dest && bitmap && old && !redirected(top));
    CHECK(pPrintWindow(top, dest, PW_CLIENTONLY));
    CHECK(printed == 1 && !redirected(top));
    CHECK(!pPrintWindow(top, NULL, PW_CLIENTONLY) && !redirected(top));
    CHECK(pSelectObject(dest, old) == bitmap && pDeleteObject(bitmap) && pDeleteDC(dest));
    CHECK(pReleaseDC(top, frame) && !pWindowFromDC(frame) && pWindowFromDC(client) == top);
    CHECK(pReleaseDC(top, client));
    CHECK(pDestroyWindow(top) && pPeekMessageW(&event, root, hook, hook, PM_REMOVE));
    CHECK(event.wParam == 2 && (HWND)event.lParam == top); /* HSHELL_WINDOWDESTROYED */
    CHECK(remove(root) && !remove(root));
    CHECK(pDestroyWindow(root) && pUnregisterClassW(cls.lpszClassName, cls.hInstance));
    puts("window_shell OK");
    puts("PASS user32_window_shell");
    return 0;
}
