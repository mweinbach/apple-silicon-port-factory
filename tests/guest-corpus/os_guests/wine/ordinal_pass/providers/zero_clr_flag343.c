#include "check.h"

typedef BYTE *(WINAPI *flag_fn)(void);
static flag_fn flag;

static DWORD WINAPI read_flag(void *expected) {
    BYTE *p = flag();
    if (p != expected || *p != 1) return 1;
    *p = 0;
    return 0;
}

int main(void) {
    HMODULE rt = LoadLibraryW(L"mscorwks.dll");
    CHECK(rt && is_port_builtin(rt));
    flag = (flag_fn)(void *)GetProcAddress(rt, "GetAddrOfContractShutoffFlag");
    CHECK(flag);
    BYTE *p = flag();
    CHECK(p && !*p && p == flag());
    *p = 1;
    CHECK(!HeapFree(GetProcessHeap(), 0, p));
    HANDLE thread = CreateThread(NULL, 0, read_flag, p, 0, NULL);
    CHECK(thread && WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0);
    DWORD code;
    CHECK(GetExitCodeThread(thread, &code) && code == 0);
    CHECK(CloseHandle(thread));
    CHECK(p == flag() && *p == 0);
    CHECK(FreeLibrary(rt));
    puts("PASS zero_clr_flag343");
    return 0;
}
