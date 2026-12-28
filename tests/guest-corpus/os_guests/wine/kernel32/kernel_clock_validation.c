// Exercise the guest Win64 setter ABI only with impossible calendar values.
// The Rust tests exercise the valid-input privilege gate.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL(WINAPI *setter_fn)(const SYSTEMTIME *);

static int check_api(HMODULE module, const char *name) {
    setter_fn set = (setter_fn)GetProcAddress(module, name);
    CHECK(set != NULL);
    SYSTEMTIME invalid[] = {
        {2024, 13, 0, 1, 1, 2, 3, 4},
        {2001, 4, 0, 31, 0, 0, 0, 0},
        {2024, 1, 0, 1, 24, 0, 0, 0},
        {2024, 1, 0, 1, 0, 0, 0, 1000},
    };
    for (size_t i = 0; i < sizeof(invalid) / sizeof(invalid[0]); ++i) {
        unsigned char raw[sizeof(SYSTEMTIME) + 2];
        memset(raw, 0xa7, sizeof(raw));
        memcpy(raw + 1, &invalid[i], sizeof(SYSTEMTIME));
        SetLastError(0x1234);
        CHECK(!set((const SYSTEMTIME *)(raw + 1)));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        CHECK(raw[0] == 0xa7 && raw[sizeof(raw) - 1] == 0xa7);
        CHECK(!memcmp(raw + 1, &invalid[i], sizeof(SYSTEMTIME)));
    }
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    HMODULE base = LoadLibraryW(L"kernelbase.dll");
    CHECK(kernel && base);
    CHECK(check_api(kernel, "SetLocalTime") == 0);
    CHECK(check_api(kernel, "SetSystemTime") == 0);
    CHECK(check_api(base, "SetLocalTime") == 0);
    CHECK(check_api(base, "SetSystemTime") == 0);
    CHECK(FreeLibrary(base));
    puts("PASS kernel_clock_validation");
    return 0;
}
