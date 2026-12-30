// Exercise the requested compatibility names and the pre-existing ordinal.
#include "check.h"
typedef BOOL(WINAPI *FileA)(const char *);
typedef BOOL(WINAPI *FileW)(const WCHAR *);
typedef int(WINAPI *Dispatch)(HWND);

int main(void) {
    HMODULE shell = LoadLibraryA("shell32.dll");
    HMODULE path = LoadLibraryA("shlwapi.dll");
    HMODULE user = LoadLibraryA("user32.dll");
    CHECK(shell && path && user);
    FileA a = (FileA)GetProcAddress(shell, "PathIsFileSpecA");
    FileW w = (FileW)GetProcAddress(shell, "PathIsFileSpecW");
    CHECK(a && w);
    FileA target_a = (FileA)GetProcAddress(path, "PathIsFileSpecA");
    FileW target_w = (FileW)GetProcAddress(path, "PathIsFileSpecW");
    CHECK(target_a && target_w);
    // A forwarded export can have a distinct PE entry thunk.
    const char *inputs[] = {"*.txt", "c:file", "folder\\name", ""};
    const WCHAR *wide[] = {L"\u00ef.txt", L"c:file", L"folder\\name", L""};
    for (int i = 0; i < 4; ++i) {
        CHECK(a(inputs[i]) == target_a(inputs[i]));
        CHECK(w(wide[i]) == target_w(wide[i]));
    }
    CHECK(a(inputs[0]) && w(wide[0]));
    CHECK(!a(inputs[1]) && !a(inputs[2]) && !w(wide[1]) && !w(wide[2]));

    Dispatch schedule = (Dispatch)GetProcAddress(user, "ScheduleDispatchNotification");
    Dispatch ordinal = (Dispatch)GetProcAddress(user, MAKEINTRESOURCEA(2582));
    CHECK(schedule && schedule == ordinal);
    CHECK(!schedule(NULL));
    HWND hwnd = CreateWindowExW(0, L"STATIC", L"notify", WS_POPUP, 0, 0, 30, 30, NULL, NULL, NULL, NULL);
    CHECK(hwnd && schedule(hwnd) == 2 && ordinal(hwnd) == 2);
    CHECK(DestroyWindow(hwnd) && !schedule(hwnd));
    puts("PASS export_aliases");
    return 0;
}
