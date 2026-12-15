// win32kfull 26100.863 DisableProcessWindowFiltering and win32kbase
// InitClientInfo publish bit 2 in CLIENTINFO+0xe0 on x64.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>

typedef BOOL (WINAPI *Disable)(void);
static uint64_t flags(void) {
    uint64_t v;
    memcpy(&v, (BYTE *)NtCurrentTeb() + 0x8e0, sizeof(v));
    return v;
}
static DWORD WINAPI check_client(void *unused) {
    (void)unused;
    GetDesktopWindow();
    return (DWORD)(flags() & 4);
}
static DWORD new_client(void) {
    HANDLE h = CreateThread(NULL, 0, check_client, NULL, 0, NULL);
    DWORD code = ~0u;
    if (h) {
        if (WaitForSingleObject(h, 5000) == WAIT_OBJECT_0)
            GetExitCodeThread(h, &code);
        CloseHandle(h);
    }
    return code;
}
int main(void) {
    HMODULE m = LoadLibraryW(L"win32u.dll");
    CHECK(m);
    Disable disable = (Disable)(void *)GetProcAddress(m, "NtUserDisableProcessWindowFiltering");
    CHECK(disable && GetDesktopWindow());
    CHECK(!(flags() & 4) && new_client() == 0);
    uint64_t before = flags() | (UINT64_C(1) << 53);
    memcpy((BYTE *)NtCurrentTeb() + 0x8e0, &before, sizeof(before));
    SetLastError(0x410a);
    CHECK(disable() == TRUE && GetLastError() == 0x410a);
    CHECK(flags() == (before | 4));
    CHECK(disable() == TRUE && flags() == (before | 4));
    CHECK(new_client() == 4);
    CHECK(FreeLibrary(m));
    puts("PASS zero_filter410");
    return 0;
}
