// Windows 11 26100: USER32 #2571 and WIN32U share a subtree flag queried by #2572.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *SetCore)(HWND, BOOL);
typedef BOOL (WINAPI *IsCore)(HWND);

static HWND make(HWND parent, DWORD style) {
    return CreateWindowExW(0, L"STATIC", L"", style, 0, 0, 80, 60,
                           parent, NULL, GetModuleHandleW(NULL), NULL);
}

int main(void) {
    HMODULE user = LoadLibraryA("user32.dll"), win = LoadLibraryA("win32u.dll");
    CHECK(user && win);
    SetCore set = (SetCore)(void *)GetProcAddress(user, "SetCoreWindow");
    SetCore nt = (SetCore)(void *)GetProcAddress(win, "NtUserSetCoreWindow");
    IsCore query = (IsCore)(void *)GetProcAddress(user, MAKEINTRESOURCEA(2572));
    CHECK(set && nt && query);
    CHECK((void *)set == (void *)GetProcAddress(user, MAKEINTRESOURCEA(2571)));
    CHECK(!GetProcAddress(user, "IsCoreWindow"));
    HWND a = make(NULL, WS_POPUP), b = make(NULL, WS_POPUP);
    HWND child = make(a, WS_CHILD), owned = make(a, WS_POPUP);
    CHECK(a && b && child && owned);
    CHECK(!query(a) && !query(child));
    SetLastError(0x5511);
    CHECK(set(a, 17) && GetLastError() == 0x5511);
    CHECK(query(a) == TRUE && query(child) == TRUE && !query(owned));
    HWND leaf = make(child, WS_CHILD);
    CHECK(leaf && query(leaf));
    CHECK(SetParent(child, b) == a && !query(child) && !query(leaf));
    CHECK(SetParent(child, a) == b && query(child) && query(leaf));
    CHECK(nt(child, TRUE) && SetParent(child, b) == a);
    CHECK(query(child) && query(leaf) && !query(b));
    CHECK(nt(child, FALSE) && !query(child) && !query(leaf));
    CHECK(nt(a, FALSE) && !query(a));
    CHECK(!nt(GetDesktopWindow(), TRUE) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(DestroyWindow(b) && !query(leaf));
    CHECK(!set(child, TRUE) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(DestroyWindow(a));
    puts("PASS zero_core359");
    return 0;
}
