/* Win64 USER32 window state and owner dispatch probe. */
#undef _WIN32_WINNT
#include "check.h"
#define LOAD(n)                                                  \
    __typeof__(&n) p##n = (__typeof__(&n))GetProcAddress(u, #n); \
    CHECK(p##n)
#define PLACE(h, a) pSetWindowPos((h), (a), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE)
static LRESULT(WINAPI *fallback)(HWND, UINT, WPARAM, LPARAM);
static HWND(WINAPI *activepopup)(HWND);
static HWND shell, tracked, observed;
static unsigned cancel_steps, veto, custombounds;
static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_ACTIVATE && LOWORD(w) && tracked && h == tracked)
        observed = activepopup(shell);
    if (m == WM_QUERYOPEN && veto)
        return 0;
    if (m == WM_GETMINMAXINFO && custombounds) {
        MINMAXINFO *info = (MINMAXINFO *)l;
        info->ptMaxPosition = (POINT){65, 75};
        info->ptMaxSize = (POINT){370, 245};
    }
    if (h == tracked) {
        if (m == WM_CANCELMODE)
            cancel_steps = cancel_steps * 10 + 1;
        if (m == WM_CAPTURECHANGED)
            cancel_steps = cancel_steps * 10 + 2;
        if (m == WM_ENABLE)
            cancel_steps = cancel_steps * 10 + (w ? 4 : 3);
    }
    return fallback(h, m, w, l);
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll");
    CHECK(u);
    LOAD(RegisterClassW);
    LOAD(UnregisterClassW);
    LOAD(DefWindowProcW);
    LOAD(CreateWindowExW);
    LOAD(DestroyWindow);
    LOAD(GetLastActivePopup);
    LOAD(GetParent);
    LOAD(SetActiveWindow);
    LOAD(GetWindow);
    LOAD(EnableWindow);
    LOAD(SetWindowPos);
    LOAD(GetWindowLongW);
    LOAD(SetWindowLongA);
    LOAD(GetWindowLongPtrW);
    LOAD(SetWindowLongPtrW);
    LOAD(SetCapture);
    LOAD(GetCapture);
    LOAD(SendMessageW);
    LOAD(IsWindowVisible);
    LOAD(ShowWindow);
    LOAD(IsIconic);
    LOAD(IsZoomed);
    LOAD(GetWindowPlacement);
    LOAD(GetWindowRect);
    fallback = pDefWindowProcW;
    activepopup = pGetLastActivePopup;
    WNDCLASSW cls = {0};
    cls.hInstance = GetModuleHandleW(NULL);
    cls.lpszClassName = L"WineNextPopup";
    cls.lpfnWndProc = proc;
    CHECK(pRegisterClassW(&cls));
#define MAKE(parent, style) \
    pCreateWindowExW(0, cls.lpszClassName, L"Title", style, 10, 20, 210, 125, parent, 0, cls.hInstance, NULL)
    shell = MAKE(NULL, WS_POPUP | WS_VISIBLE);
    CHECK(shell && activepopup(shell) == shell && !pGetWindow(shell, GW_ENABLEDPOPUP));
    HWND a = MAKE(shell, WS_POPUP | WS_VISIBLE);
    HWND b = MAKE(shell, WS_POPUP);
    HWND c = MAKE(a, WS_POPUP);
    CHECK(a && b && c && pGetWindow(shell, GW_ENABLEDPOPUP) == a);
    pShowWindow(b, SW_SHOWNOACTIVATE);
    CHECK(pGetWindow(shell, GW_ENABLEDPOPUP) == b);
    CHECK(!pEnableWindow(b, FALSE) && pGetWindow(shell, GW_ENABLEDPOPUP) == a);
    CHECK(pEnableWindow(b, TRUE));
    pShowWindow(c, SW_SHOWNOACTIVATE);
    tracked = c;
    pSetActiveWindow(c);
    CHECK(observed == c && activepopup(shell) == c && activepopup(a) == c);
    CHECK(pGetWindow(shell, GW_ENABLEDPOPUP) == c && pGetWindow(a, GW_ENABLEDPOPUP) == c);
    CHECK(!pSetWindowLongPtrW(a, GWLP_HWNDPARENT, (LONG_PTR)c));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && pGetParent(a) == shell);
    pSetActiveWindow(b);
    CHECK(activepopup(shell) == b && activepopup(a) == c);
    CHECK(pDestroyWindow(c) && activepopup(a) == a);
    HWND child1 = MAKE(shell, WS_CHILD | WS_VISIBLE);
    HWND child2 = MAKE(shell, WS_CHILD | WS_VISIBLE);
    CHECK(child1 && child2);
    CHECK(!pGetWindowLongW(child1, GWLP_HWNDPARENT) && GetLastError() == ERROR_INVALID_INDEX);
    CHECK(!pSetWindowLongA(child1, GWLP_WNDPROC, 1) && GetLastError() == ERROR_INVALID_INDEX);
    CHECK((WNDPROC)pGetWindowLongPtrW(child1, GWLP_WNDPROC) == proc);
    CHECK(PLACE(child2, HWND_TOPMOST) && PLACE(child1, HWND_TOP));
    CHECK(pGetWindow(shell, GW_CHILD) == child2);
    CHECK(pGetWindowLongW(child2, GWL_EXSTYLE) & WS_EX_TOPMOST);
    CHECK(PLACE(child2, HWND_BOTTOM) && pGetWindow(shell, GW_CHILD) == child1);
    CHECK(!(pGetWindowLongW(child2, GWL_EXSTYLE) & WS_EX_TOPMOST));
    tracked = child1;
    pSetCapture(child1);
    cancel_steps = 0;
    CHECK(!pEnableWindow(child1, FALSE) && !pGetCapture());
    CHECK(pEnableWindow(child1, TRUE) && cancel_steps == 1234);
    pSendMessageW(child1, WM_SETREDRAW, FALSE, 0);
    CHECK(!pIsWindowVisible(child1));
    pSendMessageW(child1, WM_SETREDRAW, TRUE, 0);
    CHECK(pIsWindowVisible(child1));
    CHECK(pSendMessageW(child1, WM_NOTIFYFORMAT, 0, NF_QUERY) == NFR_UNICODE);
    custombounds = 1;
    pShowWindow(b, SW_MAXIMIZE);
    RECT r;
    CHECK(pIsZoomed(b) && pGetWindowRect(b, &r));
    CHECK(r.left == 65 && r.top == 75 && r.right == 435 && r.bottom == 320);
    pShowWindow(b, SW_MINIMIZE);
    WINDOWPLACEMENT wp = {.length = sizeof(wp)};
    CHECK(pIsIconic(b) && !pIsZoomed(b) && pGetWindowPlacement(b, &wp));
    CHECK((wp.flags & WPF_RESTORETOMAXIMIZED) && wp.showCmd == SW_SHOWMINIMIZED);
    veto = 1;
    pShowWindow(b, SW_RESTORE);
    CHECK(pIsIconic(b));
    veto = 0;
    pShowWindow(b, SW_RESTORE);
    CHECK(!pIsIconic(b) && pIsZoomed(b));
    pShowWindow(b, SW_RESTORE);
    CHECK(!pIsZoomed(b));
    CHECK(pDestroyWindow(shell));
    CHECK(pUnregisterClassW(cls.lpszClassName, cls.hInstance));
    puts("window_owner ok");
    puts("PASS user32_window_owner");
    return 0;
}
