// Inert, detached PE32+ fixture with a single unaligned DIR64 data field.
#undef _WIN32_WINNT
#include "check.h"
#include <imagehlp.h>
#define BIND(name) __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); CHECK(p_##name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"imagehlp.dll");
    CHECK(dll);
    BIND(MapAndLoad); BIND(UnMapAndLoad);
    BIND(GetImageConfigInformation); BIND(SetImageConfigInformation);
    BIND(ReBaseImage); BIND(ReBaseImage64); BIND(CheckSumMappedFile);
    VOID (WINAPI *remove_relocs)(PCHAR) = (void *)GetProcAddress(dll, "RemoveRelocations");
    CHECK(remove_relocs);
    BYTE image[1536] = {0};
    IMAGE_DOS_HEADER *dos = (void *)image;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 128;
    IMAGE_NT_HEADERS64 *nt = (void *)(image + 128);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.NumberOfSections = 2;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->FileHeader.Characteristics = IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE;
    nt->FileHeader.TimeDateStamp = 40;
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    nt->OptionalHeader.SizeOfHeaders = 512;
    nt->OptionalHeader.SectionAlignment = 4096;
    nt->OptionalHeader.FileAlignment = 512;
    nt->OptionalHeader.ImageBase = 0x400000;
    nt->OptionalHeader.SizeOfInitializedData = 1024;
    nt->OptionalHeader.SizeOfImage = 12288;
    IMAGE_DATA_DIRECTORY *dirs = nt->OptionalHeader.DataDirectory;
    dirs[IMAGE_DIRECTORY_ENTRY_BASERELOC] = (IMAGE_DATA_DIRECTORY){8192, 12};
    dirs[IMAGE_DIRECTORY_ENTRY_LOAD_CONFIG] = (IMAGE_DATA_DIRECTORY){4096, 16};
    IMAGE_SECTION_HEADER *sec = IMAGE_FIRST_SECTION(nt);
    for (int i = 0; i < 2; i++) {
        strcpy((char *)sec[i].Name, i ? ".reloc" : ".data");
        sec[i].VirtualAddress = (i+1)*4096;
        sec[i].SizeOfRawData = sec[i].Misc.VirtualSize = 512;
        sec[i].PointerToRawData = (i+1)*512;
        sec[i].Characteristics = IMAGE_SCN_MEM_READ | IMAGE_SCN_CNT_INITIALIZED_DATA
            | (i ? IMAGE_SCN_MEM_DISCARDABLE : 0);
    }
    image[512] = 16;
    ULONGLONG target = 0x401abc;
    memcpy(image + 533, &target, sizeof(target));
    DWORD relocations[] = {4096, 12, (IMAGE_REL_BASED_DIR64 << 12) | 21};
    memcpy(image + 1024, relocations, sizeof(relocations));

    char temp[MAX_PATH], name[MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, temp) && GetTempFileNameA(temp, "reb", 0, name));
    HANDLE h = CreateFileA(name, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD n = 0;
    CHECK(WriteFile(h, image, sizeof(image), &n, NULL) && n == sizeof(image));
    CHECK(CloseHandle(h));
    LOADED_IMAGE view = {0};
    IMAGE_LOAD_CONFIG_DIRECTORY config = {0};
    CHECK(p_MapAndLoad(name, NULL, &view, TRUE, TRUE));
    CHECK(p_GetImageConfigInformation(&view, &config) && config.Size == 16);
    CHECK(!p_SetImageConfigInformation(&view, &config) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(p_UnMapAndLoad(&view));
    CHECK(p_MapAndLoad(name, NULL, &view, TRUE, FALSE));
    config.Size = 20;
    CHECK(!p_SetImageConfigInformation(&view, &config) && GetLastError() == ERROR_BAD_LENGTH);
    config.Size = 16;
    config.TimeDateStamp = 0xabc;
    CHECK(p_SetImageConfigInformation(&view, &config));
    CHECK(p_UnMapAndLoad(&view));
    ULONG old_size = 5, size = 6;
    ULONG_PTR old = 7, next = 0x600000;
    CHECK(!p_ReBaseImage(name, NULL, TRUE, FALSE, FALSE, 4096, &old_size, &old, &size, &next, 0));
    CHECK(old_size == 5 && size == 6 && old == 7 && next == 0x600000);
    CHECK(p_ReBaseImage(name, NULL, FALSE, FALSE, FALSE, 0, &old_size, &old, &size, &next, 0));
    CHECK(old == 0x400000 && size == 12288 && old_size == 12288);
    ULONG64 old64 = 0, next64 = 0x240000000ULL;
    CHECK(p_ReBaseImage64(name, NULL, TRUE, FALSE, FALSE, 0, &old_size, &old64, &size, &next64, 0));
    CHECK(old64 == 0x400000 && size == 12288);
    remove_relocs(name);
    h = CreateFileA(name, GENERIC_READ, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE && ReadFile(h, image, sizeof(image), &n, NULL) && n == 1024);
    CHECK(CloseHandle(h) && DeleteFileA(name));
    CHECK(nt->FileHeader.TimeDateStamp == 41 && nt->OptionalHeader.ImageBase == next64);
    CHECK(nt->FileHeader.NumberOfSections == 1 && nt->OptionalHeader.SizeOfImage == 8192);
    CHECK(!dirs[IMAGE_DIRECTORY_ENTRY_BASERELOC].VirtualAddress);
    CHECK(nt->FileHeader.Characteristics & IMAGE_FILE_RELOCS_STRIPPED);
    memcpy(&target, image + 533, sizeof(target));
    CHECK(target == next64 + 0x1abc);
    memcpy(&config, image + 512, 16);
    CHECK(config.TimeDateStamp == 0xabc);
    DWORD actual = 0, stored = 0;
    CHECK(p_CheckSumMappedFile(image, n, &stored, &actual) && actual == stored);
    puts("PASS aux_rebase");
    return 0;
}
