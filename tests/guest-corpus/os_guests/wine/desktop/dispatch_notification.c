// USER32 #2582 is an ordinal-only entry point. Exercise its INT(HWND)
// signature through both PE modules and recheck the destroyed handle.
#include "check.h"

typedef INT(WINAPI *dispatch_fn)(HWND);

int main(void) {
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE sys = LoadLibraryW(L"win32u.dll");
    CHECK(user && sys);
    dispatch_fn slot = (dispatch_fn)(void *)GetProcAddress(user, MAKEINTRESOURCEA(2582));
    dispatch_fn call = (dispatch_fn)(void *)GetProcAddress(sys, "NtUserScheduleDispatchNotification");
    CHECK(slot && call);
    CHECK(!GetProcAddress(user, "ScheduleDispatchNotification"));
    CHECK(!GetProcAddress(user, "NtUserScheduleDispatchNotification"));
    CHECK(!GetProcAddress(user, "#2582"));
    CHECK(slot(NULL) == 0 && call(NULL) == 0);
    HWND hwnd = CreateWindowExW(0, L"STATIC", NULL, WS_POPUP, 100, 100, 200, 200, NULL, NULL, NULL, NULL);
    CHECK(hwnd && IsWindow(hwnd));
    CHECK(PostMessageW(hwnd, WM_APP, 17, 29));
    GetQueueStatus(QS_POSTMESSAGE);
    CHECK(slot(hwnd) == 2 && call(hwnd) == 2);
    DWORD status = GetQueueStatus(QS_POSTMESSAGE);
    CHECK(!LOWORD(status) && (HIWORD(status) & QS_POSTMESSAGE));
    MSG msg;
    CHECK(PeekMessageW(&msg, hwnd, WM_APP, WM_APP, PM_REMOVE));
    CHECK(msg.wParam == 17 && msg.lParam == 29);
    CHECK(!(HIWORD(GetQueueStatus(QS_POSTMESSAGE)) & QS_POSTMESSAGE));
    CHECK(DestroyWindow(hwnd));
    CHECK(slot(hwnd) == 0 && call(hwnd) == 0);
    puts("PASS dispatch_notification");
    return 0;
}
