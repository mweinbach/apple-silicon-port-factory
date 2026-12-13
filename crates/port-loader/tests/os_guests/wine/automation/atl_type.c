// ATL 8 registration from an isolated data-only module and .tlb sidecar.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <oleauto.h>

#define BASE L"C:\\automation-851a72cb"
#define MOD BASE L"\\probe.dll"
#define TLB BASE L"\\probe.tlb"
static const GUID libid = {0x851a72cb, 0x10b4, 0x4da1, {0x83, 0xee, 0x86, 0x44, 0x06, 0x11, 0x5c, 0x71}};
typedef HRESULT(WINAPI *Register)(HINSTANCE, LPCOLESTR);
static int module_file, library_file;
static HMODULE module;

static int run(void) {
    HMODULE ole = LoadLibraryA("oleaut32.dll");
    HMODULE atl = LoadLibraryA("atl80.dll");
    CHECK(ole && atl);
    Register add = (Register)GetProcAddress(atl, "AtlRegisterTypeLib");
    Register remove = (Register)GetProcAddress(atl, "AtlUnRegisterTypeLib");
    CHECK(add && (void *)add == (void *)GetProcAddress(atl, MAKEINTRESOURCEA(19)));
    CHECK(remove && (void *)remove == (void *)GetProcAddress(atl, MAKEINTRESOURCEA(55)));
    CHECK(remove(NULL, L"\\..\\bad") == E_INVALIDARG);
    __typeof__(&CreateTypeLib2) create = (void *)GetProcAddress(ole, "CreateTypeLib2");
    __typeof__(&QueryPathOfRegTypeLib) query = (void *)GetProcAddress(ole, "QueryPathOfRegTypeLib");
    __typeof__(&SysFreeString) drop = (void *)GetProcAddress(ole, "SysFreeString");
    CHECK(create && query && drop);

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
    IMAGE_SECTION_HEADER *section = IMAGE_FIRST_SECTION(nt);
    memcpy(section->Name, ".rdata", 6);
    section->VirtualAddress = 4096;
    section->PointerToRawData = 512;
    section->Misc.VirtualSize = section->SizeOfRawData = 512;
    section->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;
    HANDLE file = CreateFileW(MOD, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    module_file = 1;
    DWORD n = 0;
    BOOL wrote = WriteFile(file, image, sizeof(image), &n, NULL);
    CHECK(CloseHandle(file) && wrote && n == sizeof(image));
    module = LoadLibraryW(MOD);
    CHECK(module);
    file = CreateFileW(TLB, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    library_file = 1;
    CHECK(CloseHandle(file));
    ICreateTypeLib2 *writer = NULL;
    CHECK(create(SYS_WIN64, TLB, &writer) == S_OK && writer);
    CHECK(ICreateTypeLib2_SetName(writer, L"Registration") == S_OK);
    CHECK(ICreateTypeLib2_SetGuid(writer, &libid) == S_OK);
    CHECK(ICreateTypeLib2_SetVersion(writer, 7, 2) == S_OK);
    CHECK(ICreateTypeLib2_SetLcid(writer, 0x409) == S_OK);
    CHECK(ICreateTypeLib2_SaveAllChanges(writer) == S_OK);
    ICreateTypeLib2_Release(writer);
    BSTR path = NULL;
    CHECK(FAILED(query(&libid, 7, 2, 0x409, &path)));
    CHECK(add(module, NULL) == S_OK);
    CHECK(query(&libid, 7, 2, 0x409, &path) == S_OK && path && !_wcsicmp(path, TLB));
    drop(path);
    path = NULL;
    CHECK(remove(module, L"\\1") == S_OK);
    CHECK(FAILED(query(&libid, 7, 2, 0x409, &path)));
    CHECK(FAILED(remove(module, NULL)));
    return 0;
}

int main(void) {
    CHECK(CreateDirectoryW(BASE, NULL));
    int status = run();
    if (module)
        FreeLibrary(module);
    if (library_file)
        CHECK(DeleteFileW(TLB));
    if (module_file)
        CHECK(DeleteFileW(MOD));
    CHECK(RemoveDirectoryW(BASE));
    if (!status)
        puts("PASS atl_type");
    return status;
}
