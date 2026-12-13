#undef _WIN32_WINNT
#include "check.h"

typedef const RUNTIME_FUNCTION *(WINAPI *lookup_fn)(ULONG_PTR, ULONG_PTR *, ULONG *);
typedef const void *(WINAPI *directory_fn)(HMODULE, BOOL, USHORT, ULONG *);

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    HMODULE self = GetModuleHandleW(NULL);
    CHECK(ntdll && self);
    lookup_fn lookup = (lookup_fn)(void *)GetProcAddress(ntdll, "RtlLookupFunctionTable");
    directory_fn directory = (directory_fn)(void *)GetProcAddress(ntdll, "RtlImageDirectoryEntryToData");
    CHECK(lookup && directory);
    const IMAGE_DOS_HEADER *dos = (const IMAGE_DOS_HEADER *)self;
    const IMAGE_NT_HEADERS64 *nt = (const IMAGE_NT_HEADERS64 *)((BYTE *)self + dos->e_lfanew);
    IMAGE_DATA_DIRECTORY expected = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXCEPTION];
    CHECK(expected.VirtualAddress && expected.Size >= sizeof(RUNTIME_FUNCTION));
    ULONG length = 0;
    const void *dir = directory(self, TRUE, IMAGE_DIRECTORY_ENTRY_EXCEPTION, &length);
    CHECK(dir == (BYTE *)self + expected.VirtualAddress && length == expected.Size);
    ULONG_PTR base = 0x12345678;
    ULONG size = 0x12345678;
    SetLastError(0x78787878);
    CHECK(!lookup((ULONG_PTR)&size, &base, &size));
    CHECK(base == 0x12345678 && size == 0x12345678);
    const RUNTIME_FUNCTION *table = lookup((ULONG_PTR)&main, &base, &size);
    CHECK(table == dir && size == length && base == (ULONG_PTR)self);
    ULONG_PTR pc = (ULONG_PTR)&main - base;
    ULONG found = 0;
    for (ULONG i = 0; i < size / sizeof(*table); ++i)
        if (table[i].BeginAddress <= pc && pc < table[i].EndAddress)
            ++found;
    CHECK(found == 1);
    CHECK(GetLastError() == 0x78787878);
    HMODULE fixture = LoadLibraryW(L"version.dll");
    CHECK(fixture && FreeLibrary(fixture));
    base = 0x87654321;
    size = 0x87654321;
    CHECK(!lookup((ULONG_PTR)fixture, &base, &size));
    CHECK(base == 0x87654321 && size == 0x87654321);
    puts("PASS ntdll_function_table");
    return 0;
}
