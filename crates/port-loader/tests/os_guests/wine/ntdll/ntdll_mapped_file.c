#undef _WIN32_WINNT
#include "check.h"

#define INVALID_ADDRESS ((LONG)0xc0000141)
#define CONFLICT ((LONG)0xc0000018)
#define NOT_SAME ((LONG)0xc00000d4)

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    BYTE *image = (BYTE *)GetModuleHandleW(NULL);
    CHECK(nt && kernel && image);
    typedef LONG(WINAPI * compare_t)(const void *, const void *);
    compare_t same = (compare_t)(void *)GetProcAddress(nt, "NtAreMappedFilesTheSame");
    CHECK(same);

    WCHAR name[1024];
    DWORD len = GetModuleFileNameW(NULL, name, 1024);
    CHECK(len && len < 1024);
    HANDLE file = CreateFileW(name, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                              NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    HANDLE section = CreateFileMappingW(file, NULL, PAGE_READONLY, 0, 0, NULL);
    CHECK(section && CloseHandle(file));
    BYTE *a = MapViewOfFile(section, FILE_MAP_READ, 0, 0, 4096);
    BYTE *b = MapViewOfFile(section, FILE_MAP_READ, 0, 0, 4096);
    CHECK(a && b && a != b && CloseHandle(section));
    BYTE *allocation = VirtualAlloc(NULL, 4096, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
    CHECK(allocation);

    SetLastError(0x11223344);
    CHECK(same(NULL, NULL) == INVALID_ADDRESS);
    CHECK(same(allocation, NULL) == INVALID_ADDRESS);
    CHECK(same(allocation, allocation + 1) == CONFLICT);
    CHECK(same(a, allocation) == CONFLICT);
    CHECK(same(nt, nt) == 0);
    CHECK(same(nt, kernel) == NOT_SAME);
    CHECK(same(image, nt) == NOT_SAME);
    CHECK(same(a, b) == NOT_SAME);
    CHECK(same(a, a + 4095) == 0);
    CHECK(same(image, image + 64) == 0);
    CHECK(same(image + 64, a + 7) == 0);
    CHECK(same(image, b) == 0);
    CHECK(same(a, image) == NOT_SAME);
    CHECK(GetLastError() == 0x11223344);

    CHECK(UnmapViewOfFile(a));
    CHECK(same(image, a) == INVALID_ADDRESS);
    CHECK(same(image, b + 1) == 0);
    CHECK(UnmapViewOfFile(b));
    CHECK(VirtualFree(allocation, 0, MEM_RELEASE));
    puts("PASS ntdll_mapped_file");
    return 0;
}
