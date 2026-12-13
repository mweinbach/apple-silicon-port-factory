// Win64 local guest queue only. Every drag has a preposted release or cancellation.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(m, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(m, #name); \
    CHECK(name != NULL)
int main(void) {
    HMODULE u = LoadLibraryW(L"user32.dll"), nt = LoadLibraryW(L"win32u.dll");
    CHECK(u && nt);
    BIND(u, HWND, CreateWindowExW, DWORD, LPCWSTR, LPCWSTR, DWORD, INT, INT, INT, INT, HWND, HMENU, HINSTANCE,
         void *);
    BIND(u, BOOL, DestroyWindow, HWND);
    BIND(u, BOOL, DragDetect, HWND, POINT);
    BIND(u, HWND, GetCapture, void);
    BIND(u, INT, GetSystemMetrics, INT);
    BIND(u, BOOL, PeekMessageW, MSG *, HWND, UINT, UINT, UINT);
    BIND(u, void, PostQuitMessage, INT);
    BIND(nt, BOOL, NtUserGetKeyboardState, BYTE *);
    BIND(nt, BOOL, NtUserSetKeyboardState, const BYTE *);
    BIND(nt, BOOL, NtUserPostMessage, HWND, UINT, WPARAM, LPARAM);
    BIND(nt, BOOL, NtUserDragDetect, HWND, INT, INT);
    BIND(nt, BOOL, NtUserGetWindowDisplayAffinity, HWND, DWORD *);
    HWND hwnd = CreateWindowExW(0, L"Static", L"drag", 0, 0, 0, 32, 32, HWND_MESSAGE, NULL, NULL, NULL);
    CHECK(hwnd);
    BYTE saved[256], held[256] = {0};
    CHECK(NtUserGetKeyboardState(saved));
    CHECK(NtUserSetKeyboardState(held));
    CHECK(!NtUserDragDetect(hwnd, 0, 0) && !GetCapture());
    held[VK_LBUTTON] = 0x80;
    CHECK(NtUserSetKeyboardState(held));
    POINT start = {-42, 351};
    int dx = GetSystemMetrics(SM_CXDRAG), dy = GetSystemMetrics(SM_CYDRAG);
    CHECK(dx > 0 && dy > 0);
#define MOVE(x0, y0) CHECK(NtUserPostMessage(hwnd, WM_MOUSEMOVE, MK_LBUTTON, MAKELPARAM((x0), (y0))))
#define UP() CHECK(NtUserPostMessage(hwnd, WM_LBUTTONUP, 0, 0))
    MOVE(start.x - dx, start.y + dy - 1);
    UP();
    CHECK(!DragDetect(hwnd, start) && !GetCapture());
    MOVE(start.x + dx, start.y);
    UP();
    CHECK(NtUserDragDetect(hwnd, start.x, start.y) && !GetCapture());
    MSG m;
    CHECK(PeekMessageW(&m, hwnd, WM_LBUTTONUP, WM_LBUTTONUP, PM_REMOVE));
    CHECK(NtUserPostMessage(hwnd, WM_KEYDOWN, VK_ESCAPE, 0));
    MOVE(200, 200);
    UP();
    CHECK(!DragDetect(hwnd, start) && !GetCapture());
    CHECK(PeekMessageW(&m, hwnd, WM_KEYDOWN, WM_KEYDOWN, PM_REMOVE) && m.wParam == VK_ESCAPE);
    CHECK(PeekMessageW(&m, hwnd, WM_MOUSEMOVE, WM_MOUSEMOVE, PM_REMOVE));
    CHECK(PeekMessageW(&m, hwnd, WM_LBUTTONUP, WM_LBUTTONUP, PM_REMOVE));
    PostQuitMessage(43);
    CHECK(!NtUserDragDetect(hwnd, 0, 0) && !GetCapture());
    CHECK(PeekMessageW(&m, NULL, WM_QUIT, WM_QUIT, PM_REMOVE) && m.message == WM_QUIT && m.wParam == 43);
    CHECK(NtUserSetKeyboardState(saved));
    BYTE flags[6];
    memset(flags, 0x15, sizeof(flags));
    CHECK(!NtUserGetWindowDisplayAffinity(hwnd, NULL));
    CHECK(NtUserGetWindowDisplayAffinity(hwnd, (void *)(flags + 1)));
    CHECK(flags[0] == 0x15 && flags[1] == 0 && flags[4] == 0 && flags[5] == 0x15);
    CHECK(DestroyWindow(hwnd));
    puts("win32u_drag ok");
    puts("PASS win32u_drag");
    return 0;
}
