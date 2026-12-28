// VC14 experimental filesystem raw helpers on a guest-local temporary file.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(R,F,N,...) R (WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll,N); CHECK(F)
static int run(const char *module) {
    HMODULE dll = LoadLibraryA(module);
    CHECK(dll);
    BIND(uint64_t, links, "_Hard_links", LPCWSTR);
    BIND(int, mode, "_Chmod", LPCWSTR, unsigned);
    BIND(void *, space, "_Statvfs", void *, LPCWSTR);
    BIND(void *, target, "_Symlink_get", void *, LPCWSTR);
    BYTE raw[26];
    memset(raw, 0xa5, sizeof raw);
    CHECK(space(raw + 1, NULL) == raw + 1);
    for (int j = 1; j < 25; ++j) CHECK(raw[j] == 0xff);
    CHECK(raw[0] == 0xa5 && raw[25] == 0xa5);
    CHECK(links(L"bad?name") == UINT64_MAX);
    CHECK(mode(L"bad?name", 0444) == -1);
    WCHAR dir[MAX_PATH], file[MAX_PATH];
    DWORD length = GetTempPathW(MAX_PATH, dir);
    CHECK(length && length < MAX_PATH);
    CHECK(GetTempFileNameW(dir, L"cpf", 0, file));
    CHECK(links(file) == 1);
    CHECK(!mode(file, 0444));
    CHECK(GetFileAttributesW(file) & FILE_ATTRIBUTE_READONLY);
    CHECK(!mode(file, 0020));
    CHECK(!(GetFileAttributesW(file) & FILE_ATTRIBUTE_READONLY));
    CHECK(space(raw + 1, dir) == raw + 1);
    uint64_t q[3];
    memcpy(q, raw+1, sizeof q);
    CHECK(q[0] && q[0] != UINT64_MAX && q[0] >= q[1] && q[1] >= q[2]);
    memset(raw, 0x71, sizeof raw);
    CHECK(target(raw + 1, file) == raw + 1);
    CHECK(raw[0] == 0x71 && !raw[1] && !raw[2] && raw[3] == 0x71);
    CHECK(DeleteFileW(file));
    CHECK(links(file) == UINT64_MAX);
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    CHECK(!run("msvcp140.dll"));
    CHECK(!run("msvcp_win.dll"));
    puts("PASS cpp_filesystem");
    return 0;
}
