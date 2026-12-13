// Read only the embedded version resource of this self-contained guest.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, name, type, ...)                                           \
    type(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)

__asm__(".section .rsrc$01,\"dr\"\n"
        ".p2align 2\n"
        ".globl version_fixture\n"
        "version_fixture:\n"
        ".long 0,0,0,0x10000,16,0x80000018\n"
        ".long 0,0,0,0x10000,1,0x80000030\n"
        ".long 0,0,0,0x10000,0x409,0x48\n"
        ".rva version_root\n"
        ".long version_end-version_root,0,0\n"
        ".section .rdata,\"dr\"\n"
        ".p2align 2\n"
        "version_root:\n"
        ".short version_end-version_root,52,0\n"
        ".short 86,83,95,86,69,82,83,73,79,78,95,73,78,70,79,0\n"
        ".p2align 2\n"
        ".long 0xfeef04bd,0x10000,0x70008,0x9000a,0,0,0,0,0,0,0,0,0\n"
        "strings_section:\n"
        ".short version_end-strings_section,0,1\n"
        ".short 83,116,114,105,110,103,70,105,108,101,73,110,102,111,0\n"
        ".p2align 2\n"
        "strings_table:\n"
        ".short version_end-strings_table,0,1\n"
        ".short 48,52,48,57,48,52,98,48,0\n"
        ".p2align 2\n"
        "description:\n"
        ".short version_end-description,6,1\n"
        ".short 70,105,108,101,68,101,115,99,114,105,112,116,105,111,110,0\n"
        ".p2align 2\n"
        ".short 0x5317,0x90e8,0x20,0xd834,0xdd1e,0\n"
        "version_end:\n"
        ".text\n");
extern const unsigned char version_fixture[];

static DWORD read32(const void *p) {
    DWORD v;
    memcpy(&v, p, 4);
    return v;
}
static BYTE *readptr(const void *p) {
    BYTE *v;
    memcpy(&v, p, 8);
    return v;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE version = LoadLibraryW(L"version.dll");
    HMODULE kb = GetModuleHandleW(L"kernelbase.dll");
    CHECK(version && kb);
    BIND(version, GetFileVersionInfoSizeW, DWORD, LPCWSTR, LPDWORD);
    BIND(kb, GetFileVersionInfoSizeExW, DWORD, DWORD, LPCWSTR, LPDWORD);
    BIND(kb, GetFileVersionInfoW, BOOL, LPCWSTR, DWORD, DWORD, LPVOID);
    BIND(version, GetFileVersionInfoExW, BOOL, DWORD, LPCWSTR, DWORD, DWORD, LPVOID);
    BIND(version, VerQueryValueA, BOOL, LPCVOID, LPCSTR, LPVOID *, PUINT);
    BIND(kb, VerQueryValueW, BOOL, LPCVOID, LPCWSTR, LPVOID *, PUINT);
    HRSRC data = FindResourceW(NULL, MAKEINTRESOURCEW(1), MAKEINTRESOURCEW(16));
    CHECK((const BYTE *)data == version_fixture + 0x48);
    DWORD base_size = SizeofResource(NULL, data);
    CHECK(base_size >= 120 && base_size < 1024);
    WCHAR path[1024];
    DWORD n = GetModuleFileNameW(NULL, path, 1024);
    CHECK(n && n < 1024);
    BYTE *page = VirtualAlloc(NULL, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(page);
    memset(page, 0xad, 0x4000);
    DWORD *saved = (DWORD *)(page + 1);
    PUINT na = (PUINT)(page + 13), nw = (PUINT)(page + 21);
    LPVOID *a = (LPVOID *)(page + 33), *w = (LPVOID *)(page + 45);
    BYTE *record = page + 65;
    DWORD old;
    CHECK(VirtualProtect(page + 4096, 4096, PAGE_NOACCESS, &old));
    DWORD size = pGetFileVersionInfoSizeW(path, saved);
    CHECK(size == 2 * base_size + 4);
    CHECK(pGetFileVersionInfoSizeExW(2, path, NULL) == size);
    CHECK(pGetFileVersionInfoExW(2, path, 0, size, record));
    CHECK(pGetFileVersionInfoW(path, 0, size, record));
    CHECK(pVerQueryValueW(record, NULL, w, nw));
    CHECK(pVerQueryValueA(record, "\\StringFileInfo\\040904b0\\filedescription", a, na));
    CHECK(pVerQueryValueW(record, L"\\StringFileInfo\\040904b0\\FileDescription", w, nw));
    CHECK(!pVerQueryValueA(record, "\\StringFileInfo", (LPVOID *)(page + 4092), na));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualProtect(page + 4096, 4096, PAGE_READWRITE, &old));
    CHECK(old == PAGE_NOACCESS);
    CHECK(read32(saved) == 0 && page[0] == 0xad && page[5] == 0xad);
    CHECK(page[4095] == 0xad && page[4096] == 0xad && page[65 + size] == 0xad);
    CHECK(!memcmp(record + base_size, "FE2X", 4));
    const BYTE expected[] = {0xe5, 0x8c, 0x97, 0xe9, 0x83, 0xa8, 0x20, 0xf0, 0x9d, 0x84, 0x9e, 0};
    const WCHAR wide[] = {0x5317, 0x90e8, 0x20, 0xd834, 0xdd1e, 0};
    CHECK(read32(na) == sizeof(expected) && read32(nw) == 6);
    CHECK(readptr(a) >= record + base_size + 4 && readptr(a) + sizeof(expected) <= record + size);
    CHECK(!memcmp(readptr(a), expected, sizeof(expected)));
    CHECK(!memcmp(readptr(w), wide, sizeof(wide)));
    LPVOID before = readptr(a);
    CHECK(!pVerQueryValueA(record, "\\Absent", a, na));
    CHECK(readptr(a) == before && read32(na) == 0 && GetLastError() == ERROR_RESOURCE_TYPE_NOT_FOUND);
    CHECK(VirtualFree(page, 0, MEM_RELEASE));
    CHECK(FreeLibrary(version));
    puts("PASS kernel_version");
    return 0;
}
