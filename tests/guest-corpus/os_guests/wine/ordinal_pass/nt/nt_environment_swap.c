/* Process-environment ownership, x64 PEB fields and Win32/NT coherence. */
#undef _WIN32_WINNT
#include "check.h"

typedef LONG (WINAPI *create_fn)(BYTE, WCHAR **);
typedef LONG (WINAPI *destroy_fn)(WCHAR *);
typedef void (WINAPI *swap_fn)(WCHAR *, WCHAR **);

static WCHAR *block(BYTE *params) {
    WCHAR *p;
    memcpy(&p, params + 0x80, sizeof(p));
    return p;
}
static SIZE_T capacity(BYTE *params) {
    SIZE_T bytes;
    memcpy(&bytes, params + 0x3f0, sizeof(bytes));
    return bytes;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = GetModuleHandleA("ntdll.dll");
    CHECK(nt);
    create_fn create = (void *)GetProcAddress(nt, "RtlCreateEnvironment");
    destroy_fn destroy = (void *)GetProcAddress(nt, "RtlDestroyEnvironment");
    swap_fn swap = (void *)GetProcAddress(nt, "RtlSetCurrentEnvironment");
    CHECK(create && destroy && swap);
    BYTE *peb, *params;
    memcpy(&peb, (BYTE *)NtCurrentTeb() + 0x60, sizeof(peb));
    memcpy(&params, peb + 0x20, sizeof(params));
    WCHAR *before = block(params);
    CHECK(before && capacity(params) == HeapSize(GetProcessHeap(), 0, before));
    WCHAR *empty = NULL;
    CHECK(!create(FALSE, &empty) && empty && !*empty);
    BYTE storage[10] = {0};
    storage[0] = 0xa5;
    storage[9] = 0x5a;
    swap(empty, (WCHAR **)(storage + 1));
    WCHAR *old;
    memcpy(&old, storage + 1, sizeof(old));
    CHECK(old == before && storage[0] == 0xa5 && storage[9] == 0x5a);
    CHECK(block(params) == empty && capacity(params) == sizeof(WCHAR));
    WCHAR value[64];
    CHECK(!GetEnvironmentVariableW(L"SystemRoot", value, 64));
    CHECK(GetLastError() == ERROR_ENVVAR_NOT_FOUND);
    CHECK(SetEnvironmentVariableW(L"WineSwap", L"new"));
    CHECK(GetEnvironmentVariableW(L"wineswap", value, 64) == 3 && !wcscmp(value, L"new"));
    WCHAR *grown = block(params);
    CHECK(grown && !wcscmp(grown, L"WineSwap=new") && !grown[13]);
    CHECK(capacity(params) == HeapSize(GetProcessHeap(), 0, grown));
    WCHAR *copy = NULL;
    CHECK(!create(TRUE, &copy) && copy != grown && !wcscmp(copy, grown));
    swap(copy, NULL);
    CHECK(block(params) == copy);
    WCHAR *detached = NULL;
    swap(old, &detached);
    CHECK(detached == copy && block(params) == before);
    CHECK(!destroy(detached));
    puts("PASS nt_environment_swap");
    return 0;
}
