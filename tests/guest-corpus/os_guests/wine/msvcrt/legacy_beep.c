// Only invalid frequencies. No playback or supported-tone requests.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL(WINAPI *WinBeep)(DWORD, DWORD);
typedef void(__cdecl *CrtBeep)(unsigned, unsigned);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    const char *dlls[] = {"kernel32.dll", "kernelbase.dll", "crtdll.dll",   "msvcrt.dll",   "msvcr80.dll",
                          "msvcr90.dll",  "msvcr100.dll",   "msvcr110.dll", "msvcr120.dll", "ucrtbase.dll"};
    const DWORD bad[] = {0, 36, 32768, 0xffffffff};
    int calls = 0;
    for (int i = 0; i < 10; ++i) {
        HMODULE module = LoadLibraryA(dlls[i]);
        CHECK(module);
        FARPROC symbol = GetProcAddress(module, i < 2 ? "Beep" : "_beep");
        CHECK(symbol);
        for (int j = 0; j < 4; ++j) {
            SetLastError(0x1234);
            if (i < 2) {
                CHECK(!((WinBeep)(void *)symbol)(bad[j], 1));
            } else {
                ((CrtBeep)(void *)symbol)(bad[j], 1);
            }
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
            ++calls;
        }
        if (i == 9) {
            CrtBeep bridge = (void *)GetProcAddress(module, "_o__beep");
            CHECK(bridge);
            SetLastError(0x2345);
            bridge(36, 1);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
            ++calls;
        }
    }
    CHECK(calls == 41);
    puts("PASS legacy_beep");
    return 0;
}
