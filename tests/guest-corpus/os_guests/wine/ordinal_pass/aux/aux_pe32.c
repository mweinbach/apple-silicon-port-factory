// A Win64 caller rebases a detached PE32 data fixture containing a HIGHADJ pair.
#undef _WIN32_WINNT
#include "check.h"
#include <imagehlp.h>

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"imagehlp.dll");
    CHECK(dll);
    __typeof__(&ReBaseImage64) rebase = (void *)GetProcAddress(dll, "ReBaseImage64");
    CHECK(rebase);

    BYTE image[1024] = {0}, actual[sizeof(image)];
    IMAGE_DOS_HEADER *dos = (void *)image;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 128;
    IMAGE_NT_HEADERS32 *nt = (void *)(image + 128);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_I386;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->FileHeader.Characteristics = IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_32BIT_MACHINE;
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR32_MAGIC;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    nt->OptionalHeader.SizeOfHeaders = 512;
    nt->OptionalHeader.SectionAlignment = 4096;
    nt->OptionalHeader.FileAlignment = 512;
    nt->OptionalHeader.ImageBase = 0x400000;
    nt->OptionalHeader.SizeOfInitializedData = 512;
    nt->OptionalHeader.SizeOfImage = 8192;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_BASERELOC] =
        (IMAGE_DATA_DIRECTORY){4096 + 256, 16};
    IMAGE_SECTION_HEADER *sec = (void *)(&nt->OptionalHeader + 1);
    strcpy((char *)sec->Name, ".data");
    sec->VirtualAddress = 4096;
    sec->SizeOfRawData = sec->Misc.VirtualSize = 512;
    sec->PointerToRawData = 512;
    sec->Characteristics = IMAGE_SCN_MEM_READ | IMAGE_SCN_CNT_INITIALIZED_DATA;
    WORD words[] = {0x0040, 0xbeef, 0x0041, 0xa55a};
    memcpy(image + 513, words, sizeof(words));
    DWORD block[] = {4096, 16, 0x20031001, 0x90004005};
    memcpy(image + 768, block, sizeof(block));

    char temp[MAX_PATH], name[MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, temp) && GetTempFileNameA(temp, "pe3", 0, name));
    for (int valid = 0; valid <= 1; ++valid) {
        DWORD pair = valid ? 0x90004005 : 0x40050000;
        memcpy(image + 780, &pair, sizeof(pair));
        HANDLE h = CreateFileA(name, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        DWORD n = 0;
        CHECK(h != INVALID_HANDLE_VALUE);
        CHECK(WriteFile(h, image, sizeof(image), &n, NULL) && n == sizeof(image));
        CHECK(CloseHandle(h));
        ULONG old_size = 5, size = 6;
        ULONG64 old = 7, next = 0x120000;
        CHECK(rebase(name, NULL, TRUE, FALSE, FALSE, 0, &old_size, &old, &size, &next, 0) == valid);
        if (!valid) CHECK(old_size == 5 && size == 6 && old == 7);
        else CHECK(old_size == 8192 && size == old_size && old == 0x400000);
        h = CreateFileA(name, GENERIC_READ, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h != INVALID_HANDLE_VALUE);
        CHECK(ReadFile(h, actual, sizeof(actual), &n, NULL) && n == sizeof(actual));
        CHECK(CloseHandle(h));
        if (!valid) {
            CHECK(!memcmp(image, actual, sizeof(image)));
        } else {
            WORD expected[] = {0x0012, 0xbeef, 0x0013, 0xa55a};
            CHECK(!memcmp(expected, actual + 513, sizeof(expected)));
            CHECK(!memcmp(image + 768, actual + 768, sizeof(block)));
        }
    }
    CHECK(DeleteFileA(name));
    puts("PASS aux_pe32");
    return 0;
}
