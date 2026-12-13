// Private guest VFS only. GetTempFileNameW creates the single file
// owned by this process. No device, directory or pipe operations.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(var, ret, symbol, ...)                                                                  \
    ret(WINAPI *var)(__VA_ARGS__) = (ret(WINAPI *)(__VA_ARGS__))(void *)GetProcAddress(nt, #symbol); \
    CHECK(var)
#define INVALID ((LONG)0xc000000d)
#define BAD_HANDLE ((LONG)0xc0000008)
#define BAD_ADDRESS ((LONG)0xc0000005)
#define DENIED ((LONG)0xc0000022)
#define OTHER_TYPE ((LONG)0xc0000024)
#define UNSUPPORTED ((LONG)0xc00000bb)
static int complete(BYTE *s) {
    DWORD status;
    ULONGLONG info;
    memcpy(&status, s + 1, 4);
    memcpy(&info, s + 9, 8);
    CHECK(status == 0 && !info && s[0] == 0x55 && s[17] == 0x55);
    CHECK(s[5] == 0x55 && s[6] == 0x55 && s[7] == 0x55 && s[8] == 0x55);
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    BIND(flush, LONG, NtFlushBuffersFile, HANDLE, BYTE *);
    BIND(flush_ex, LONG, NtFlushBuffersFileEx, HANDLE, ULONG, const void *, ULONG, BYTE *);
    WCHAR temp[MAX_PATH], name[MAX_PATH];
    DWORD len = GetTempPathW(MAX_PATH, temp);
    CHECK(len && len < MAX_PATH && GetTempFileNameW(temp, L"nfl", 0, name));
    HANDLE w = CreateFileW(name, GENERIC_WRITE | GENERIC_READ, 7, NULL, OPEN_EXISTING, 0, NULL);
    HANDLE r = CreateFileW(name, GENERIC_READ, 7, NULL, OPEN_EXISTING, 0, NULL);
    HANDLE e = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(w != INVALID_HANDLE_VALUE && r != INVALID_HANDLE_VALUE && e);
    BYTE data[5] = {1, 2, 3, 4, 5}, readback[5] = {0};
    DWORD count = 0;
    CHECK(WriteFile(w, data, sizeof(data), &count, NULL) && count == sizeof(data));
    BYTE out[18], expected[18], *io = out + 1;
    memset(out, 0x55, sizeof(out));
    memcpy(expected, out, sizeof(out));
    SetLastError(0x2456);
    CHECK(flush(NULL, io) == BAD_HANDLE);
    CHECK(flush(e, io) == OTHER_TYPE);
    CHECK(flush(r, io) == DENIED);
    CHECK(flush(w, NULL) == BAD_ADDRESS);
    CHECK(flush(w, (BYTE *)1) == BAD_ADDRESS);
    CHECK(flush_ex(w, 2, NULL, 0, io) == UNSUPPORTED);
    CHECK(flush_ex(w, 0, NULL, 2, io) == INVALID);
    CHECK(flush_ex(w, 0, io, 0, io) == INVALID);
    CHECK(!memcmp(out, expected, sizeof(out)));
    CHECK(!flush(w, io) && !complete(out));
    memcpy(out, expected, sizeof(out));
    CHECK(!flush_ex(w, 4, NULL, 0, io) && !complete(out));
    CHECK(GetLastError() == 0x2456);
    CHECK(ReadFile(r, readback, sizeof(readback), &count, NULL) && count == sizeof(data));
    CHECK(!memcmp(readback, data, sizeof(data)));
    CHECK(CloseHandle(w) && CloseHandle(r) && CloseHandle(e));
    HANDLE append = CreateFileW(name, FILE_APPEND_DATA, 7, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(append != INVALID_HANDLE_VALUE);
    memcpy(out, expected, sizeof(out));
    CHECK(!flush(append, io) && !complete(out));
    CHECK(CloseHandle(append));
    CHECK(DeleteFileW(name));
    puts("PASS ntdll_flush");
    return 0;
}
