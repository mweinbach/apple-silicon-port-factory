/* Win64 ABI probe for ANSI window creation, subclassing, nonclient input,
   captured move/size, restored placement and virtual caption attributes. */
#undef _WIN32_WINNT
#include "check.h"
#define LOAD(mod, proc)                                                        \
    __typeof__(&proc) p##proc = (__typeof__(&proc))GetProcAddress(mod, #proc); \
    CHECK(p##proc)
typedef struct {
    DWORD selector;
    void *data;
    UINT size;
} WCA;
typedef BOOL(WINAPI *set_attr_fn)(HWND, const WCA *);
typedef BOOL(WINAPI *arranged_fn)(HWND);
static LRESULT(WINAPI *defa)(HWND, UINT, WPARAM, LPARAM);
static LRESULT(WINAPI *defw)(HWND, UINT, WPARAM, LPARAM);
static unsigned creation, moves, entered, exited;
static LRESULT CALLBACK narrow(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_NCCREATE || m == WM_CREATE) {
        CREATESTRUCTA *s = (CREATESTRUCTA *)l;
        if (s && !strcmp(s->lpszClass, "GuestAnsiFrame") &&
            !strcmp(s->lpszName, "Gr\xc3\xbc\xc3\x9f"
                                 "e") &&
            s->lpCreateParams == (void *)(uintptr_t)0x3456)
            creation |= m == WM_CREATE ? 2 : 1;
    }
    return defa(h, m, w, l);
}
static LRESULT CALLBACK wide(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_ENTERSIZEMOVE)
        entered++;
    if (m == WM_EXITSIZEMOVE)
        exited++;
    if (m == WM_MOVING)
        moves++;
    return defw(h, m, w, l);
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll"), g = LoadLibraryW(L"gdi32.dll");
    CHECK(u && g);
    LOAD(u, DefWindowProcA);
    LOAD(u, DefWindowProcW);
    LOAD(u, RegisterClassA);
    LOAD(u, CreateWindowExW);
    LOAD(u, DestroyWindow);
    LOAD(u, UnregisterClassA);
    LOAD(u, GetWindowLongPtrW);
    LOAD(u, GetWindowLongPtrA);
    LOAD(u, SetWindowLongPtrW);
    LOAD(u, CallWindowProcA);
    LOAD(u, CallWindowProcW);
    LOAD(u, IsWindowUnicode);
    LOAD(u, FindWindowW);
    LOAD(u, GetWindowTextW);
    LOAD(u, GetWindowTextLengthA);
    LOAD(u, SendMessageW);
    LOAD(u, GetCapture);
    LOAD(u, GetGUIThreadInfo);
    LOAD(u, GetWindowRect);
    LOAD(u, ScreenToClient);
    LOAD(u, MonitorFromWindow);
    LOAD(u, ShowWindow);
    LOAD(u, GetMonitorInfoW);
    LOAD(u, IsIconic);
    LOAD(u, DrawCaption);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateCompatibleBitmap);
    LOAD(g, SelectObject);
    LOAD(g, DeleteObject);
    LOAD(g, GetPixel);
    LOAD(g, DeleteDC);
    arranged_fn arranged = (arranged_fn)GetProcAddress(u, "IsWindowArranged");
    set_attr_fn attr = (set_attr_fn)GetProcAddress(u, "SetWindowCompositionAttribute");
    CHECK(arranged && attr && sizeof(WCA) == 24 && sizeof(TITLEBARINFOEX) == 140);
    defa = pDefWindowProcA;
    defw = pDefWindowProcW;
    WNDCLASSA cls = {0};
    cls.hInstance = GetModuleHandleW(NULL);
    cls.lpszClassName = "GuestAnsiFrame";
    cls.lpfnWndProc = narrow;
    CHECK(pRegisterClassA(&cls));
    HWND h = pCreateWindowExW(0, L"GuestAnsiFrame", L"Gr\u00fc\u00dfe", WS_VISIBLE | WS_OVERLAPPEDWINDOW, 120,
                              110, 398, 248, NULL, NULL, cls.hInstance, (void *)(uintptr_t)0x3456);
    CHECK(h && creation == 3 && !pIsWindowUnicode(h));
    CHECK(pFindWindowW(L"GUESTANSIFRAME", L"gr\u00dc\u00dfe") == h);
    WCHAR text[8] = {0};
    CHECK(pGetWindowTextW(h, text, 6) == 5 && !wcscmp(text, L"Gr\u00fc\u00dfe"));
    CHECK(pGetWindowTextLengthA(h) == 7);
    CHECK((WNDPROC)pGetWindowLongPtrA(h, GWLP_WNDPROC) == narrow);
    LONG_PTR alias = pGetWindowLongPtrW(h, GWLP_WNDPROC);
    CHECK(alias && (WNDPROC)alias != narrow);
    CHECK(pSetWindowLongPtrW(h, GWLP_WNDPROC, (LONG_PTR)wide) == alias);
    CHECK(pIsWindowUnicode(h));
    WNDPROC reverse = (WNDPROC)pGetWindowLongPtrA(h, GWLP_WNDPROC);
    CHECK(reverse && reverse != wide);
    CHECK(pCallWindowProcA(reverse, h, WM_SETTEXT, 0, (LPARAM) "\xc3\xa9"));
    CHECK(pCallWindowProcW((WNDPROC)alias, h, WM_GETTEXTLENGTH, 0, 0) == 1);
    CHECK(pGetWindowTextW(h, text, 2) == 1 && text[0] == 0xe9 && !text[1]);

    DWORD yes = TRUE;
    WCA data = {26, &yes, 4};
    CHECK(attr(h, &data));
    data.selector = 6;
    CHECK(attr(h, &data));
    data.selector = 24;
    CHECK(!attr(h, &data) && GetLastError() == ERROR_NOT_SUPPORTED);
    data.selector = 6;
    data.size = 3;
    CHECK(!attr(h, &data) && GetLastError() == ERROR_INVALID_PARAMETER);
    TITLEBARINFOEX i = {0};
    i.cbSize = sizeof(i);
    pSendMessageW(h, WM_GETTITLEBARINFOEX, 0, (LPARAM)&i);
    RECT r, a, caption = {0, 0, 200, 30};
    CHECK(pGetWindowRect(h, &r));
    CHECK(i.rgrect[5].left == r.left && i.rgrect[5].right > r.left);
    int y = (i.rcTitleBar.top + i.rcTitleBar.bottom) / 2;
    LPARAM press = MAKELPARAM(i.rgrect[5].left + 3, y);
    CHECK(pSendMessageW(h, WM_NCHITTEST, 0, press) == HTCLOSE);
    pSendMessageW(h, WM_NCLBUTTONDOWN, HTCLOSE, press);
    CHECK(pGetCapture() == h);
    pSendMessageW(h, WM_GETTITLEBARINFOEX, 0, (LPARAM)&i);
    CHECK(i.rgstate[5] & 8);
    pSendMessageW(h, WM_CANCELMODE, 0, 0);
    CHECK(!pGetCapture());
    HDC dc = pCreateCompatibleDC(NULL);
    HBITMAP bm = pCreateCompatibleBitmap(dc, 200, 30);
    CHECK(dc && bm);
    HGDIOBJ old = pSelectObject(dc, bm);
    CHECK(old && pDrawCaption(h, dc, &caption, DC_BUTTONS));
    CHECK(pGetPixel(dc, 110, 10) == 0x202020);
    CHECK(pSelectObject(dc, old) == bm && pDeleteObject(bm) && pDeleteDC(dc));

    MONITORINFO mi = {.cbSize = sizeof(mi)};
    CHECK(pGetMonitorInfoW(pMonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mi));
    CHECK(!arranged(h));
    POINT edge = {mi.rcMonitor.left, (mi.rcMonitor.top + mi.rcMonitor.bottom) / 2};
    CHECK(pScreenToClient(h, &edge));
    pSendMessageW(h, WM_NCLBUTTONDOWN, HTCAPTION, MAKELPARAM(r.left + 190, y));
    GUITHREADINFO gi = {.cbSize = sizeof(gi)};
    CHECK(pGetGUIThreadInfo(0, &gi) && gi.hwndMoveSize == h && (gi.flags & 2));
    pSendMessageW(h, WM_LBUTTONUP, 0, MAKELPARAM(edge.x, edge.y));
    CHECK(entered == 1 && exited == 1 && moves == 1 && !pGetCapture());
    CHECK(arranged(h) && pGetWindowRect(h, &a));
    CHECK(a.left == mi.rcWork.left && a.top == mi.rcWork.top && a.bottom == mi.rcWork.bottom);
    CHECK(a.right == mi.rcWork.left + (mi.rcWork.right - mi.rcWork.left) / 2);
    pShowWindow(h, SW_MINIMIZE);
    CHECK(pIsIconic(h) && !arranged(h));
    pShowWindow(h, SW_RESTORE);
    CHECK(arranged(h));
    pShowWindow(h, SW_RESTORE);
    CHECK(!arranged(h) && pGetWindowRect(h, &a) && !memcmp(&a, &r, sizeof(r)));
    CHECK(pDestroyWindow(h) && pUnregisterClassA(cls.lpszClassName, cls.hInstance));
    puts("window_frame ok");
    puts("PASS user32_window_frame");
    return 0;
}
