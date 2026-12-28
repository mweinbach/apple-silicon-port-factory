// Win64, headless. Resolve the noname entry through a guest PE ordinal.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(mod, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(mod, #name); \
    CHECK(name != NULL)
typedef BOOL(WINAPI *ThreadMode)(void);
static ThreadMode query, activate;
static BOOL(WINAPI *pointer_info)(UINT32, POINTER_INFO *);
static LRESULT(WINAPI *defproc)(HWND, UINT, WPARAM, LPARAM);
static UINT events;

static LRESULT CALLBACK proc(HWND h, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_POINTERUPDATE) {
        POINTER_INFO p = {0};
        if (pointer_info(LOWORD(wp), &p) && p.hwndTarget == h && p.pointerType == PT_MOUSE)
            ++events;
        return 0;
    }
    return defproc(h, msg, wp, lp);
}

static DWORD WINAPI isolated(void *unused) {
    (void)unused;
    CHECK(!query());
    CHECK(activate() && query());
    CHECK(activate() && query());
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll"), nt = LoadLibraryW(L"win32u.dll");
    CHECK(u && nt);
    ThreadMode by_slot = (ThreadMode)(void *)GetProcAddress(u, MAKEINTRESOURCEA(2561));
    CHECK(by_slot);
    CHECK(!GetProcAddress(u, "EnableMouseInPointerForThread"));
    activate = (ThreadMode)(void *)GetProcAddress(nt, "NtUserEnableMouseInPointerForThread");
    query = (ThreadMode)(void *)GetProcAddress(u, "IsMouseInPointerEnabled");
    pointer_info = (void *)GetProcAddress(u, "GetPointerInfo");
    defproc = (void *)GetProcAddress(u, "DefWindowProcW");
    CHECK(activate && query && pointer_info && defproc);
    BIND(u, ATOM, RegisterClassExW, const WNDCLASSEXW *);
    BIND(u, HWND, CreateWindowExW, DWORD, LPCWSTR, LPCWSTR, DWORD, INT, INT, INT, INT, HWND, HMENU, HINSTANCE,
         void *);
    BIND(u, BOOL, DestroyWindow, HWND);
    BIND(u, HWND, SetCapture, HWND);
    BIND(u, BOOL, ReleaseCapture, void);
    BIND(u, BOOL, PeekMessageW, MSG *, HWND, UINT, UINT, UINT);
    BIND(u, UINT, SendInput, UINT, INPUT *, INT);
    BIND(u, BOOL, EnableMouseInPointer, BOOL);
    CHECK(!query());
    HANDLE thread = CreateThread(NULL, 0, isolated, NULL, 0, NULL);
    CHECK(thread && WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0);
    DWORD result = 999;
    CHECK(GetExitCodeThread(thread, &result) && result == 0 && CloseHandle(thread));
    CHECK(!query());
    WNDCLASSEXW wc = {0};
    wc.cbSize = sizeof(wc);
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpfnWndProc = proc;
    wc.lpszClassName = L"ThreadOnlyPointer";
    CHECK(RegisterClassExW(&wc));
    HWND h =
        CreateWindowExW(0, wc.lpszClassName, L"", 0, 0, 0, 64, 64, HWND_MESSAGE, NULL, wc.hInstance, NULL);
    CHECK(h);
    SetCapture(h);
    INPUT move = {0};
    move.type = INPUT_MOUSE;
    move.mi.dx = 1;
    move.mi.dy = 1;
    move.mi.dwFlags = MOUSEEVENTF_MOVE;
    MSG m;
    CHECK(SendInput(1, &move, sizeof(move)) == 1);
    CHECK(PeekMessageW(&m, h, WM_MOUSEMOVE, WM_MOUSEMOVE, PM_REMOVE) && !events);
    CHECK(by_slot() && query());
    CHECK(SendInput(1, &move, sizeof(move)) == 1);
    CHECK(PeekMessageW(&m, h, WM_MOUSEMOVE, WM_MOUSEMOVE, PM_NOREMOVE) && !events);
    CHECK(PeekMessageW(&m, h, WM_MOUSEMOVE, WM_MOUSEMOVE, PM_REMOVE) && events == 1);
    CHECK(ReleaseCapture() && DestroyWindow(h));
    CHECK(EnableMouseInPointer(FALSE));
    CHECK(!EnableMouseInPointer(TRUE) && GetLastError() == ERROR_ACCESS_DENIED);
    puts("win32u_mouse ok");
    puts("PASS win32u_mouse");
    return 0;
}
