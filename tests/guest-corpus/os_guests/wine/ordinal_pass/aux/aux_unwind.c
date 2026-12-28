#undef _WIN32_WINNT
#include "check.h"
#include <dbghelp.h>
#define BIND(dll, name) __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); CHECK(p_##name)
typedef BOOL (WINAPI *unwind_t)(HANDLE, DWORD64, PVOID, PULONG);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll"), nt = LoadLibraryW(L"ntdll.dll");
    CHECK(dbg && nt);
    BIND(dbg, SymInitialize); BIND(dbg, SymCleanup);
    BIND(dbg, SymLoadModule64); BIND(dbg, SymUnloadModule64);
    BIND(nt, RtlAddFunctionTable); BIND(nt, RtlDeleteFunctionTable);
    unwind_t query = (void *)GetProcAddress(dbg, "SymGetUnwindInfo");
    CHECK(query);
    /* Only metadata is registered. No code is mapped or run. */
    _Alignas(16) BYTE image[256] = {0};
    DWORD64 base = (DWORD64)(uintptr_t)image;
    const BYTE record[8] = {1, 4, 1, 0, 4, 0x32, 0x5a, 0xa5};
    memcpy(image + 0x80, record, sizeof(record));
    RUNTIME_FUNCTION function = {0};
    function.BeginAddress = 0x20;
    function.EndAddress = 0x40;
    function.UnwindData = 0x80;
    HANDLE session = (HANDLE)(uintptr_t)0x701562;
    CHECK(p_SymInitialize(session, NULL, FALSE));
    CHECK(p_SymLoadModule64(session, NULL, "memory", "memory", base, sizeof(image)) == base);
    CHECK(p_RtlAddFunctionTable(&function, 1, base));
    BYTE buffer[16];
    memset(buffer, 0xab, sizeof(buffer));
    ULONG size = 0;
    CHECK(query(session, base + 0x20, NULL, &size) && size == sizeof(record));
    --size;
    CHECK(!query(session, base + 0x3f, buffer + 1, &size) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(size == sizeof(record) && buffer[1] == 0xab);
    CHECK(query(session, base + 0x3f, buffer + 1, &size) && size == sizeof(record));
    CHECK(!memcmp(record, buffer + 1, size) && buffer[0] == 0xab && buffer[9] == 0xab);
    CHECK(!query(session, base + 0x40, buffer + 1, &size) && !memcmp(record, buffer + 1, sizeof(record)));
    CHECK(p_RtlDeleteFunctionTable(&function));
    CHECK(!query(session, base + 0x20, buffer + 1, &size) && !memcmp(record, buffer + 1, sizeof(record)));
    // A low-bit indirection is a pointer to a second RUNTIME_FUNCTION.
    const BYTE v2[] = {2, 4, 3, 0, 5, 0x16, 0, 6, 4, 0x32, 0, 0};
    memcpy(image + 0x80, v2, sizeof(v2));
    memcpy(image + 0xa0, &function, sizeof(function));
    function.UnwindData = 0xa1;
    CHECK(p_RtlAddFunctionTable(&function, 1, base));
    size = sizeof(buffer) - 1;
    CHECK(query(session, base + 0x20, buffer + 1, &size) && size == sizeof(v2));
    CHECK(!memcmp(buffer + 1, v2, size));
    memcpy(image + 0xa0, &function, sizeof(function)); // self-cycle
    CHECK(!query(session, base + 0x20, buffer + 1, &size));
    CHECK(!memcmp(buffer + 1, v2, sizeof(v2)));
    CHECK(p_RtlDeleteFunctionTable(&function));
    CHECK(p_SymUnloadModule64(session, base) && p_SymCleanup(session));
    puts("PASS aux_unwind");
    return 0;
}
