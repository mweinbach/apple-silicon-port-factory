#include "check.h"

int main(void) {
    HMODULE mod = LoadLibraryW(L"faultrep.dll");
    CHECK(mod && is_port_builtin(mod));
    BOOL (WINAPI *dump)(DWORD, LPCWSTR, const void *) = (void *)GetProcAddress(mod, "CreateMinidumpW");
    CHECK(dump);
    DWORD pid = GetCurrentProcessId();
    WCHAR name[MAX_PATH];
    DWORD len = GetTempPathW(MAX_PATH, name);
    CHECK(len && len < MAX_PATH - 16);
    wcscat(name, L"guest.dmp");
    CHECK(!dump(pid + 1, name, NULL) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(!dump(pid, name, &pid) && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(GetFileAttributesW(name) == INVALID_FILE_ATTRIBUTES);
    BYTE raw[sizeof(name) + 1];
    memcpy(raw + 1, name, (wcslen(name) + 1) * sizeof(WCHAR));
    CHECK(dump(pid, (LPCWSTR)(raw + 1), NULL));
    HANDLE file = CreateFileW(name, GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    DWORD header[8], got;
    CHECK(ReadFile(file, header, sizeof(header), &got, NULL) && got == sizeof(header));
    CHECK(!memcmp(header, "MDMP", 4) && (header[1] & 0xffff) == 0xa793);
    CHECK(header[2] && header[3] >= sizeof(header));
    CHECK(CloseHandle(file) && DeleteFileW(name));
    puts("PASS zero_faultrep");
    return 0;
}
