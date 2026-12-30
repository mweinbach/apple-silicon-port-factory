// SEC_IMAGE views must remain private after their file, section, or sibling closes.
#include "check.h"
#ifndef SEC_IMAGE
#define SEC_IMAGE 0x1000000
#endif

static volatile DWORD marker = 0x17123456;
typedef PVOID(NTAPI *lookup_fn)(PVOID, PVOID *);

static int image_lifetime(void) {
    wchar_t exe[MAX_PATH];
    CHECK(GetModuleFileNameW(NULL, exe, MAX_PATH));
    HANDLE file = CreateFileW(exe, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    HANDLE raw = CreateFileMappingW(file, NULL, PAGE_READONLY, 0, 0, NULL);
    HANDLE img = CreateFileMappingW(file, NULL, PAGE_READONLY | SEC_IMAGE, 0, 0, NULL);
    CHECK(raw && img && CloseHandle(file));
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    lookup_fn find = (lookup_fn)GetProcAddress(ntdll, "RtlPcToFileHeader");
    lookup_fn alias = (lookup_fn)GetProcAddress(GetModuleHandleW(L"kernel32.dll"), "RtlPcToFileHeader");
    CHECK(find && alias);
    void *data = MapViewOfFile(raw, FILE_MAP_READ, 0, 0, 0);
    CHECK(data && CloseHandle(raw));
    void *base = (void *)1;
    CHECK(!find(data, &base) && !base);
    CHECK(!MapViewOfFile(img, FILE_MAP_READ, 0, 65536, 0));
    CHECK(!MapViewOfFile(img, FILE_MAP_READ, 0, 0, (SIZE_T)-1));
    BYTE *a = MapViewOfFile(img, FILE_MAP_READ, 0, 0, 0);
    CHECK(a && a != data && !((uintptr_t)a & 65535));
    CHECK(!MapViewOfFileEx(img, FILE_MAP_READ, 0, 0, 0, a));
    CHECK(!MapViewOfFileEx(img, FILE_MAP_READ, 0, 0, 0, (void *)GetModuleHandleW(NULL)));
    BYTE *b = MapViewOfFile(img, FILE_MAP_READ, 0, 0, 0);
    CHECK(b && b != a && b != data && CloseHandle(img));
    CHECK(*(WORD *)a == IMAGE_DOS_SIGNATURE && *(WORD *)b == IMAGE_DOS_SIGNATURE);
    MEMORY_BASIC_INFORMATION info;
    CHECK(VirtualQuery(data, &info, sizeof(info)) == sizeof(info) && info.Type == MEM_MAPPED);
    CHECK(VirtualQuery(a, &info, sizeof(info)) == sizeof(info) && info.Type == MEM_IMAGE &&
          info.AllocationBase == a && info.Protect == PAGE_READONLY);
    CHECK(alias(a + 1, &base) == a && base == a);
    CHECK(find(a + 1, &base) == a && base == a);
    SIZE_T delta = (BYTE *)&marker - (BYTE *)GetModuleHandleW(NULL);
    CHECK(find(b + delta, &base) == b && base == b);
    CHECK(*(DWORD *)(a + delta) == marker && *(DWORD *)(b + delta) == marker);
    *(volatile DWORD *)(a + delta) = 0x76543210;
    CHECK(*(volatile DWORD *)(a + delta) == 0x76543210 && *(volatile DWORD *)(b + delta) == marker &&
          marker == 0x17123456);
    CHECK(UnmapViewOfFile(a));
    CHECK(!find(a, &base) && !base);
    CHECK(!UnmapViewOfFile(a));
    CHECK(find(b, &base) == b && base == b && *(DWORD *)(b + delta) == marker);
    CHECK(UnmapViewOfFile(data) && UnmapViewOfFile(b));
    CHECK(!find(b + delta, &base) && !base);
    CHECK(find((PVOID)&marker, &base) == GetModuleHandleW(NULL));
    CHECK(!CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, SEC_IMAGE | PAGE_READONLY, 0, 4096, NULL));
    return 0;
}

// Invalid and truncated headers must fail before a mapping handle is issued.
static int image_bad(void) {
    const WCHAR name[] = L"image-check-input.tmp";
    HANDLE h = CreateFileW(name, GENERIC_READ | GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD n;
    BYTE file[1024] = {0};
    for (int t = 0; t < 4; t++) {
        if (t >= 1) {
            IMAGE_DOS_HEADER *dos = (IMAGE_DOS_HEADER *)file;
            dos->e_magic = IMAGE_DOS_SIGNATURE;
            dos->e_lfanew = t == 1 ? 0x7fffffff : 128;
            IMAGE_NT_HEADERS *pe = (IMAGE_NT_HEADERS *)(file + 128);
            pe->Signature = IMAGE_NT_SIGNATURE;
            pe->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
            pe->FileHeader.NumberOfSections = 1;
            pe->FileHeader.SizeOfOptionalHeader = sizeof(IMAGE_OPTIONAL_HEADER);
            pe->FileHeader.Characteristics = IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_LARGE_ADDRESS_AWARE;
            pe->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
            pe->OptionalHeader.SizeOfHeaders = 512;
            pe->OptionalHeader.SizeOfImage = 8192;
            pe->OptionalHeader.SectionAlignment = 4096;
            pe->OptionalHeader.FileAlignment = 512;
            IMAGE_SECTION_HEADER *s = IMAGE_FIRST_SECTION(pe);
            s->VirtualAddress = t == 2 ? 4096 : 8192;
            s->SizeOfRawData = 512;
            s->Misc.VirtualSize = 512;
            s->PointerToRawData = t == 2 ? 1024 : 512;
            s->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;
        }
        CHECK(SetFilePointer(h, 0, NULL, FILE_BEGIN) == 0 && WriteFile(h, file, sizeof(file), &n, NULL) &&
              n == sizeof(file));
        CHECK(!CreateFileMappingW(h, NULL, PAGE_READONLY | SEC_IMAGE, 0, 0, NULL) &&
              GetLastError() == ERROR_BAD_EXE_FORMAT);
    }
    HANDLE raw = CreateFileMappingW(h, NULL, PAGE_READONLY, 0, 0, NULL);
    CHECK(raw && CloseHandle(raw));
    CHECK(GetFileSize(h, NULL) == sizeof(file) && CloseHandle(h));
    CHECK(DeleteFileW(name));
    return 0;
}

int main(void) {
    CHECK(!image_bad());
    CHECK(!image_lifetime());
    puts("PASS section_views");
    return 0;
}
