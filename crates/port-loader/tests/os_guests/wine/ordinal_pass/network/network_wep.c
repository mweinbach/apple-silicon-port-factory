// WSOCK32 and WS2_32 share the no-argument legacy DLL exit hook.
#undef _WIN32_WINNT
#include "check.h"

typedef void (WINAPI *exit_fn)(void);
typedef int (WINAPI *startup_fn)(WORD, void *);
typedef int (WINAPI *cleanup_fn)(void);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE legacy = LoadLibraryW(L"wsock32.dll");
    HMODULE current = LoadLibraryW(L"ws2_32.dll");
    CHECK(legacy && current);
    exit_fn old = (exit_fn)(void *)GetProcAddress(legacy, MAKEINTRESOURCEA(500));
    exit_fn hook = (exit_fn)(void *)GetProcAddress(current, MAKEINTRESOURCEA(500));
    startup_fn startup = (startup_fn)(void *)GetProcAddress(legacy, "WSAStartup");
    cleanup_fn cleanup = (cleanup_fn)(void *)GetProcAddress(current, "WSACleanup");
    CHECK(old && hook && startup && cleanup);
    CHECK((void *)old == (void *)GetProcAddress(legacy, "WEP"));
    CHECK((void *)hook == (void *)GetProcAddress(current, "WEP"));
    CHECK(!GetProcAddress(legacy, MAKEINTRESOURCEA(499)));
    CHECK(!GetProcAddress(current, MAKEINTRESOURCEA(501)));
    BYTE data[410];
    memset(data, 0x5a, sizeof(data));
    CHECK(!startup(0x202, data + 1));
    SetLastError(0x1234);
    old();
    hook();
    CHECK(GetLastError() == 0x1234 && data[0] == 0x5a && data[409] == 0x5a);
    CHECK(!cleanup());
    puts("PASS network_wep");
    return 0;
}
