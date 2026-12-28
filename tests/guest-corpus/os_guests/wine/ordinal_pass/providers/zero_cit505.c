#include "check.h"
#include <stdint.h>

typedef LONGLONG (WINAPI *Cit)(ULONGLONG, ULONGLONG);

static DWORD shared_tick(void) {
    ULONGLONG ticks = *(volatile ULONGLONG *)(uintptr_t)0x7ffe0320;
    DWORD scale = *(volatile DWORD *)(uintptr_t)0x7ffe0004;
    return (DWORD)((ticks * scale) >> 24);
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    Cit ordinal = (Cit)(void *)GetProcAddress(user32, (LPCSTR)(uintptr_t)2597);
    CHECK(ordinal && !GetProcAddress(user32, "CitSetInfo") && !GetProcAddress(user32, "SetCITInfo"));
    Cit report = (Cit)(void *)GetProcAddress(win32u, "NtUserCitSetInfo");
    volatile DWORD *last = (volatile DWORD *)(uintptr_t)0x7ffe02e4;
    CHECK(report && !GetForegroundWindow());
    DWORD initial = *last;
    SetLastError(0x501a);
    CHECK(report(0, 1) == (LONG)0xc0000003);
    CHECK(report(1, 1) == (LONG)0xc00000bb);
    CHECK(report(1, 0x10001) == (LONG)0xc0000225);
    CHECK(*last == initial && GetLastError() == 0x501a);

    HWND w = CreateWindowExW(0, L"Static", L"CIT", WS_POPUP | WS_VISIBLE,
                             0, 0, 32, 32, NULL, NULL, NULL, NULL);
    CHECK(w && SetForegroundWindow(w) && GetForegroundWindow() == w);
    CHECK(report(1, 0x40) == (LONG)0xc00000bb && *last == initial);
    DWORD before = shared_tick();
    CHECK(before - initial > 1000);
    SetLastError(0x501b);
    CHECK(report(1, 1) == 0 && GetLastError() == 0x501b);
    DWORD stamp = *last;
    CHECK(stamp != initial && stamp - before <= shared_tick() - before);
    CHECK(ordinal(0x10001, 2) == 0 && *last == stamp);
    Sleep(1050);
    before = shared_tick();
    CHECK(ordinal(1, 0x10001) == 0);
    CHECK(*last - stamp > 1000 && *last - before <= shared_tick() - before);
    stamp = *last;
    CHECK(DestroyWindow(w));
    CHECK(report(1, 1) == (LONG)0xc00000bb && *last == stamp);
    CHECK(FreeLibrary(user32) && FreeLibrary(win32u));
    puts("PASS zero_cit505");
    return 0;
}
