// Private USER32 ordinals from Wine 12 user32.spec and the Win32u query.
#undef _WIN32_WINNT
#include "check.h"
typedef UINT_PTR (WINAPI *delegate_fn)(void *, void *, void *, void *, void *, void *);
typedef BOOL (WINAPI *undelegate_fn)(HWND, UINT);
typedef BOOL (WINAPI *touch_fn)(BOOL);
typedef BOOL (WINAPI *boost_fn)(HWND, DWORD, const HANDLE *);
typedef LRESULT (WINAPI *enable_fn)(HWND, BOOL);
typedef BOOL (WINAPI *query_fn)(HWND);
typedef BOOL (WINAPI *precision_fn)(HWND, BOOL);
#define SLOT(n) GetProcAddress(u, MAKEINTRESOURCEA(n))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE u = LoadLibraryW(L"user32.dll");
    HMODULE sys = LoadLibraryW(L"win32u.dll");
    CHECK(u && sys);
    delegate_fn delegate = (delegate_fn)(void *)SLOT(2503);
    undelegate_fn release = (undelegate_fn)(void *)SLOT(2504);
    touch_fn touch = (touch_fn)(void *)SLOT(2546);
    boost_fn boost = (boost_fn)(void *)SLOT(2665);
    enable_fn enable = (enable_fn)(void *)SLOT(2704);
    query_fn query = (query_fn)(void *)SLOT(2705);
    query_fn native_query = (query_fn)(void *)GetProcAddress(sys, "NtUserIsChildWindowDpiMessageEnabled");
    CHECK(delegate && release && touch && boost && enable && query && native_query);
    CHECK(SLOT(2503) == GetProcAddress(u, "DelegateInput"));
    CHECK(SLOT(2504) == GetProcAddress(u, "UndelegateInput"));
    CHECK(SLOT(2665) == GetProcAddress(u, "SetAdditionalForegroundBoostProcesses"));
    CHECK(!GetProcAddress(u, "#2546") && !GetProcAddress(u, "#2704") && !GetProcAddress(u, "#2705"));
    CHECK(!GetProcAddress(u, "RegisterTouchPadCapable") && !GetProcAddress(u, "NtUserRegisterTouchPadCapable"));
    CHECK(!GetProcAddress(u, "EnableChildWindowDpiMessage") && !GetProcAddress(u, "IsChildWindowDpiMessageEnabled"));
    CHECK(!GetProcAddress(u, "NtUserIsChildWindowDpiMessageEnabled"));
    SetLastError(0x12345678);
    CHECK(!delegate(NULL, NULL, NULL, NULL, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0);
    CHECK(!release(NULL, 0));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    BYTE bytes[16];
    memset(bytes, 0xac, sizeof(bytes));
    CHECK(!delegate(NULL, NULL, NULL, NULL, NULL, bytes + 1));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(bytes[0] == 0xac && bytes[1] == 0xac && bytes[15] == 0xac);
    CHECK(touch(TRUE) && touch(TRUE) && touch(FALSE) && touch(FALSE));
    CHECK(!touch(FALSE) && GetLastError() == ERROR_NOT_FOUND);
    CHECK(!boost(NULL, 1, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!query(NULL) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    HWND hwnd = CreateWindowExW(0, L"STATIC", NULL, WS_POPUP, 0, 0, 100, 50, NULL, NULL, NULL, NULL);
    CHECK(hwnd && !query(hwnd));
    CHECK(enable(hwnd, TRUE) && query(hwnd) && native_query(hwnd));
    CHECK(enable(hwnd, FALSE) && !query(hwnd) && !native_query(hwnd));
    HANDLE self = GetCurrentProcess();
    CHECK(boost(hwnd, 1, &self) && boost(hwnd, 0, NULL));
    CHECK(!boost(hwnd, 0, &self) && GetLastError() == ERROR_INVALID_PARAMETER);
    precision_fn precision = (precision_fn)(void *)GetProcAddress(u, "RegisterPrecisionTouchpadWindow");
    CHECK(SLOT(2689) == GetProcAddress(u, "RegisterPrecisionTouchpadWindow"));
    CHECK(precision && precision(hwnd,TRUE) && precision(hwnd,FALSE) && precision(hwnd,FALSE));
    CHECK(DestroyWindow(hwnd));
    CHECK(!precision(hwnd, TRUE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!enable(hwnd, TRUE) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!query(hwnd) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    puts("PASS user_fixed_input");
    return 0;
}
