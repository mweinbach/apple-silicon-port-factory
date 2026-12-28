// KernelBase LocalFree ownership, unaligned output descriptors and guarded
// loader buffers sharing a host page. No file operations or identity changes.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, type, name, ...)                                           \
    type(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)

static DWORD read32(const void *p) {
    DWORD v;
    memcpy(&v, p, sizeof(v));
    return v;
}
static void *readptr(const void *p) {
    void *v;
    memcpy(&v, p, sizeof(v));
    return v;
}

static int capabilities(HMODULE kb) {
    BIND(kb, BOOL, DeriveCapabilitySidsFromName, LPCWSTR, PSID **, PDWORD, PSID **, PDWORD);
    BIND(kb, BOOL, GetTokenInformation, HANDLE, TOKEN_INFORMATION_CLASS, LPVOID, DWORD, PDWORD);
    BYTE out[32];
    PSID **ga = (PSID **)(out + 1), **ca = (PSID **)(out + 17);
    PDWORD ng = (PDWORD)(out + 11), nc = (PDWORD)(out + 27);
    memset(out, 0xcc, sizeof(out));
    CHECK(!pDeriveCapabilitySidsFromName(L"__ab", ga, ng, ga, nc));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && read32(out + 1) == 0xcccccccc);
    for (int i = 0; i < 2; i++) {
        CHECK(pDeriveCapabilitySidsFromName(i ? L"InternetClient" : L"__ab", ga, ng, ca, nc));
        CHECK(read32(ng) == 1 && read32(nc) == 1 && out[0] == 0xcc && out[31] == 0xcc);
        CHECK(out[9] == 0xcc && out[15] == 0xcc && out[16] == 0xcc && out[25] == 0xcc);
        PSID *groups = readptr(ga), *caps = readptr(ca);
        CHECK(groups && caps && groups != caps);
        BYTE *group = groups[0], *cap = caps[0];
        CHECK(group && cap && group != cap);
        CHECK(group[0] == 1 && group[1] == 9 && group[7] == 5 && read32(group + 8) == 32);
        CHECK(cap[0] == 1 && cap[7] == 15 && read32(cap + 8) == 3);
        if (i) {
            CHECK(cap[1] == 2 && read32(cap + 12) == 1);
        } else {
            CHECK(cap[1] == 10 && read32(cap + 12) == 1024);
            CHECK(read32(cap + 16) == 0xddd798eb && !memcmp(group + 12, cap + 16, 32));
        }
        CHECK(!LocalFree(groups) && !LocalFree(group) && !LocalFree(cap) && !LocalFree(caps));
    }
    memset(out, 0x5a, sizeof(out));
    CHECK(!pGetTokenInformation((HANDLE)(INT_PTR)-4, TokenType, out + 1, 3, ng));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && read32(ng) == 4 && read32(out + 1) == 0x5a5a5a5a);
    CHECK(pGetTokenInformation((HANDLE)(INT_PTR)-4, TokenType, out + 1, 4, ng));
    CHECK(read32(ng) == 4 && read32(out + 1) == TokenPrimary && out[0] == 0x5a && out[5] == 0x5a);
    return 0;
}

static int loader(HMODULE k) {
    BIND(k, HMODULE, LoadPackagedLibrary, LPCWSTR, DWORD);
    BIND(k, BOOL, SetDllDirectoryW, LPCWSTR);
    BIND(k, DWORD, GetDllDirectoryW, DWORD, LPWSTR);
    BIND(k, BOOL, GetModuleHandleExW, DWORD, LPCWSTR, HMODULE *);
    CHECK(!pLoadPackagedLibrary(L"kernel32.dll", 0) && GetLastError() == 15700);
    BYTE *base = VirtualAlloc(NULL, 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(base);
    memset(base, 0xcc, 4096);
    LPCWSTR name = (LPCWSTR)(base + 1), dir = (LPCWSTR)(base + 65);
    LPWSTR copy = (LPWSTR)(base + 129);
    HMODULE *module = (HMODULE *)(base + 193);
    memcpy(base + 1, L"kernel32.dll", sizeof(L"kernel32.dll"));
    memcpy(base + 65, L"C:\\private", sizeof(L"C:\\private"));
    DWORD old = 0;
    CHECK(VirtualProtect(base + 4096, 4096, PAGE_NOACCESS, &old));
    CHECK(pGetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, name, module));
    CHECK(pSetDllDirectoryW(dir));
    CHECK(pGetDllDirectoryW(31, copy) == 10);
    CHECK(!pSetDllDirectoryW((LPCWSTR)(base + 4095)) && GetLastError() == ERROR_NOACCESS);
    CHECK(!pGetDllDirectoryW(31, (LPWSTR)(base + 4094)) && GetLastError() == ERROR_NOACCESS);
    CHECK(!pGetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_PIN, name, (HMODULE *)(base + 4096)));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualProtect(base + 4096, 4096, PAGE_READWRITE, &old) && old == PAGE_NOACCESS);
    CHECK(readptr(module) == k && base[192] == 0xcc && base[201] == 0xcc);
    CHECK(!memcmp(copy, dir, sizeof(L"C:\\private")) && base[151] == 0xcc);
    CHECK(base[4095] == 0xcc && base[4094] == 0xcc);
    CHECK(pSetDllDirectoryW(NULL));
    CHECK(VirtualFree(base, 0, MEM_RELEASE));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE k = GetModuleHandleA("kernel32.dll"), kb = GetModuleHandleA("kernelbase.dll");
    CHECK(k && kb);
    CHECK(!capabilities(kb));
    CHECK(!loader(k));
    puts("PASS kernel_loader");
    return 0;
}
