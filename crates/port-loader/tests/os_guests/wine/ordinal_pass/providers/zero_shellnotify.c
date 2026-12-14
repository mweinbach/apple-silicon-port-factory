#include "check.h"

typedef BOOL (WINAPI *SetNotify)(HWND);
typedef HWND (WINAPI *GetNotify)(void);
typedef ULONG_PTR (WINAPI *CallOne)(ULONG_PTR, UINT);

int main(void) {
    HMODULE user = LoadLibraryW(L"user32.dll"), win = LoadLibraryW(L"win32u.dll");
    CHECK(user && win);
    SetNotify set = (SetNotify)(void *)GetProcAddress(win, "NtUserSetShellChangeNotifyHWND");
    CHECK(set);
    HWND a = CreateWindowExW(0, L"STATIC", L"a", WS_POPUP, 0, 0, 32, 32, NULL, NULL, NULL, NULL);
    HWND b = CreateWindowExW(0, L"STATIC", L"b", WS_POPUP, 0, 0, 32, 32, NULL, NULL, NULL, NULL);
    CHECK(a && b && set(a));
    GetNotify get = (GetNotify)(void *)GetProcAddress(user, "GetShellChangeNotifyWindow");
    SetNotify replace = (SetNotify)(void *)GetProcAddress(user, "SetShellChangeNotifyWindow");
    CallOne call = (CallOne)(void *)GetProcAddress(win, "NtUserCallOneParam");
    CHECK(get && replace && call);
    CHECK(get() == a);
    CHECK(!set(NULL) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE && get() == a);
    CHECK(replace(b) && get() == b);
    CHECK(call((ULONG_PTR)a, 83) && get() == a);
    CHECK(DestroyWindow(b) && get() == a);
    CHECK(DestroyWindow(a) && !get());
    CHECK(!set(a) && !get());
    puts("PASS zero_shellnotify");
    return 0;
}
