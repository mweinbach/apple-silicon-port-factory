// Standalone runtime guest. All packets stay inside the virtual guest user queue.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(mod, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)
_Static_assert(sizeof(POINTER_INFO) == 96, "Win64 POINTER_INFO layout");
_Static_assert(sizeof(MOUSEMOVEPOINT) == 24, "Win64 MOUSEMOVEPOINT layout");
static LRESULT(WINAPI *defproc)(HWND, UINT, WPARAM, LPARAM);
static BOOL(WINAPI *get_info)(UINT32, POINTER_INFO *);
static struct {
    UINT code;
    POINTER_INFO frame;
} seen[3];
static UINT events;
static LRESULT CALLBACK proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg >= WM_POINTERUPDATE && msg <= WM_POINTERUP && events < 3) {
        seen[events].code = msg;
        if (get_info(LOWORD(wp), &seen[events].frame))
            ++events;
        return 0;
    }
    return defproc(hwnd, msg, wp, lp);
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll"), nt = LoadLibraryW(L"win32u.dll");
    CHECK(u && nt);
    BIND(u, ATOM, RegisterClassExW, const WNDCLASSEXW *);
    BIND(u, HWND, CreateWindowExW, DWORD, LPCWSTR, LPCWSTR, DWORD, INT, INT, INT, INT, HWND, HMENU, HINSTANCE,
         void *);
    BIND(u, BOOL, DestroyWindow, HWND);
    BIND(u, HWND, SetCapture, HWND);
    BIND(u, BOOL, ReleaseCapture, void);
    BIND(u, BOOL, PeekMessageW, MSG *, HWND, UINT, UINT, UINT);
    BIND(u, BOOL, GetCursorPos, POINT *);
    BIND(u, UINT, SendInput, UINT, INPUT *, INT);
    BIND(u, BOOL, IsMouseInPointerEnabled, void);
    BIND(u, BOOL, GetPointerType, UINT32, POINTER_INPUT_TYPE *);
    BIND(u, BOOL, GetPointerFrameInfoHistory, UINT32, UINT32 *, UINT32 *, POINTER_INFO *);
    BIND(nt, BOOL, NtUserEnableMouseInPointer, BOOL);
    BIND(nt, INT, NtUserGetMouseMovePointsEx, UINT, const MOUSEMOVEPOINT *, MOUSEMOVEPOINT *, INT, DWORD);
    BIND(nt, BOOL, NtUserGetPointerInfoList, UINT32, UINT32, UINT_PTR, UINT_PTR, SIZE_T, UINT32 *, UINT32 *,
         void *);
    BIND(nt, BOOL, NtUserGetPointerDeviceRects, HANDLE, RECT *, RECT *);
    defproc = (void *)GetProcAddress(u, "DefWindowProcW");
    get_info = (void *)GetProcAddress(u, "GetPointerInfo");
    CHECK(defproc && get_info);
    WNDCLASSEXW wc = {0};
    wc.cbSize = sizeof(wc);
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpfnWndProc = proc;
    wc.lpszClassName = L"NtMousePointerProbe";
    CHECK(RegisterClassExW(&wc));
    HWND hwnd = CreateWindowExW(0, wc.lpszClassName, L"capture", 0, 0, 0, 40, 40, HWND_MESSAGE, NULL,
                                wc.hInstance, NULL);
    CHECK(hwnd);
    SetCapture(hwnd);
    POINTER_INPUT_TYPE type = PT_TOUCH;
    CHECK(GetPointerType(1, &type) && type == PT_MOUSE);
    CHECK(!IsMouseInPointerEnabled());
    CHECK(NtUserEnableMouseInPointer(TRUE) && IsMouseInPointerEnabled());
    CHECK(!NtUserEnableMouseInPointer(FALSE) && GetLastError() == ERROR_ACCESS_DENIED);
    INPUT mouse[2] = {0};
    for (int i = 0; i < 2; ++i) {
        mouse[i].type = INPUT_MOUSE;
        mouse[i].mi.dx = 1;
        mouse[i].mi.dy = 2;
        mouse[i].mi.time = 600 + i;
        mouse[i].mi.dwFlags = MOUSEEVENTF_MOVE;
        mouse[i].mi.dwExtraInfo = 0x123456780000ull + i;
    }
    CHECK(SendInput(2, mouse, sizeof(INPUT)) == 2);
    POINT pt;
    CHECK(GetCursorPos(&pt));
    MOUSEMOVEPOINT query = {pt.x, pt.y, 601, 0}, points[2];
    CHECK(NtUserGetMouseMovePointsEx(24, &query, points, 2, GMMP_USE_DISPLAY_POINTS) == 2);
    CHECK(points[0].time == 601 && points[1].time == 600);
    CHECK(points[0].dwExtraInfo == 0x123456780001ull && points[1].dwExtraInfo == 0x123456780000ull);
    MSG msg;
    CHECK(PeekMessageW(&msg, hwnd, WM_MOUSEMOVE, WM_MOUSEMOVE, PM_NOREMOVE) && !events);
    CHECK(PeekMessageW(&msg, hwnd, WM_MOUSEMOVE, WM_MOUSEMOVE, PM_REMOVE) && msg.time == 601);
    CHECK(events == 1 && seen[0].code == WM_POINTERUPDATE && seen[0].frame.hwndTarget == hwnd);
    mouse[0].mi.dwFlags = MOUSEEVENTF_LEFTDOWN;
    mouse[1].mi.dwFlags = MOUSEEVENTF_LEFTUP;
    CHECK(SendInput(2, mouse, sizeof(INPUT)) == 2);
    CHECK(PeekMessageW(&msg, hwnd, WM_LBUTTONDOWN, WM_LBUTTONDOWN, PM_REMOVE));
    CHECK(PeekMessageW(&msg, hwnd, WM_LBUTTONUP, WM_LBUTTONUP, PM_REMOVE));
    CHECK(events == 3 && seen[1].code == WM_POINTERDOWN && seen[2].code == WM_POINTERUP);
    CHECK(seen[1].frame.ButtonChangeType == POINTER_CHANGE_FIRSTBUTTON_DOWN);
    CHECK(seen[2].frame.ButtonChangeType == POINTER_CHANGE_FIRSTBUTTON_UP);
    UINT32 rows = 0, cols = 0;
    CHECK(GetPointerFrameInfoHistory(1, &rows, &cols, NULL) && rows == 1 && cols == 1);
    BYTE data[98];
    memset(data, 0x71, sizeof(data));
    CHECK(NtUserGetPointerInfoList(1, PT_POINTER, 0, 0, 96, &rows, &cols, data + 1));
    CHECK(data[0] == 0x71 && data[97] == 0x71);
    CHECK(!memcmp(data + 1, &seen[2].frame, 96));
    RECT device, display;
    CHECK(NtUserGetPointerDeviceRects(seen[2].frame.sourceDevice, &device, &display));
    CHECK(device.right > 0 && display.right > display.left);
    CHECK(ReleaseCapture() && DestroyWindow(hwnd));
    puts("win32u_pointer ok");
    puts("PASS win32u_pointer");
    return 0;
}
