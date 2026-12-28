// This fixture runs under the guest corpus's isolated, per-mode drive C.
// Its PE image contains only read-only data, with no entry point or code.
#undef _WIN32_WINNT
#include "check.h"

#define FRAMEWORK L"C:\\Windows\\Microsoft.NET\\Framework64"
#define LIB_NAME L"shim_read_only_fixture"
#define CLR_PATH FRAMEWORK L"\\v4.0.30319\\" LIB_NAME L".dll"

static int create_sample(void) {
    static const WCHAR *parents[] = {L"C:\\Windows", L"C:\\Windows\\Microsoft.NET", FRAMEWORK,
                                     FRAMEWORK L"\\v4.0.30319"};
    for (unsigned i = 0; i < sizeof(parents) / sizeof(parents[0]); i++)
        CHECK(CreateDirectoryW(parents[i], NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    BYTE image[1024] = {0};
    IMAGE_DOS_HEADER *dos = (void *)image;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x80;
    IMAGE_NT_HEADERS64 *nt = (void *)(image + 0x80);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->FileHeader.Characteristics =
        IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_LARGE_ADDRESS_AWARE;
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.ImageBase = 0x180000000ULL;
    nt->OptionalHeader.FileAlignment = 512;
    nt->OptionalHeader.SectionAlignment = 4096;
    nt->OptionalHeader.SizeOfHeaders = 512;
    nt->OptionalHeader.SizeOfImage = 8192;
    nt->OptionalHeader.SizeOfInitializedData = 512;
    nt->OptionalHeader.Subsystem = IMAGE_SUBSYSTEM_WINDOWS_CUI;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    IMAGE_SECTION_HEADER *s = IMAGE_FIRST_SECTION(nt);
    memcpy(s->Name, ".rdata", 6);
    s->VirtualAddress = 4096;
    s->PointerToRawData = 512;
    s->Misc.VirtualSize = s->SizeOfRawData = 512;
    s->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;
    memcpy(image + 512, "CLR-SHIM", 8);

    HANDLE h = CreateFileW(CLR_PATH, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD n = 0;
    BOOL ok = WriteFile(h, image, sizeof(image), &n, NULL);
    CHECK(CloseHandle(h));
    CHECK(ok && n == sizeof(image));
    return 0;
}

static int probe(HMODULE dll) {
    HRESULT(WINAPI * load)(LPCWSTR, LPCWSTR, LPVOID, HMODULE *) =
        (void *)GetProcAddress(dll, "LoadLibraryShim");
    CHECK(load);
    HMODULE a = (HMODULE)(uintptr_t)0x1234, b = NULL;
    CHECK(load(NULL, NULL, NULL, &a) == E_POINTER && a == (HMODULE)(uintptr_t)0x1234);
    CHECK(load(LIB_NAME, NULL, NULL, NULL) == E_POINTER);
    CHECK(load(L"kernel32.dll", NULL, NULL, &a) == E_HANDLE && !a);
    CHECK(load(LIB_NAME, L"v2.0.50727", NULL, &a) == E_HANDLE && !a);
    CHECK(load(LIB_NAME, L"..\\v4.0.30319", NULL, &a) == E_HANDLE && !a);
    CHECK(load(L"..\\v4.0.30319\\" LIB_NAME, NULL, NULL, &a) == E_HANDLE && !a);
    CHECK(load(LIB_NAME, NULL, NULL, &a) == S_OK && a);
    CHECK(memcmp((BYTE *)a + 4096, "CLR-SHIM", 8) == 0);
    WCHAR file[MAX_PATH];
    CHECK(GetModuleFileNameW(a, file, MAX_PATH) && !_wcsicmp(file, CLR_PATH));
    CHECK(load(LIB_NAME L".dll", L"v4.0.30319", NULL, &b) == S_OK && a == b);
    CHECK(FreeLibrary(a));
    CHECK(GetModuleFileNameW(b, file, MAX_PATH) && !_wcsicmp(file, CLR_PATH));
    CHECK(FreeLibrary(b));
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"mscoree.dll");
    CHECK(dll && create_sample() == 0);
    int result = probe(dll);
    CHECK(DeleteFileW(CLR_PATH));
    CHECK(FreeLibrary(dll));
    CHECK(result == 0);
    puts("PASS ole_clr_library");
    return 0;
}
