// Split debug records from a private, temporary data file and read the result
// using both DbgHelp's file index query and the public DBG header format.
#undef _WIN32_WINNT
#include "check.h"
#include <imagehlp.h>
#define BIND(name) __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); CHECK(p_##name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"imagehlp.dll");
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    CHECK(dll && dbg);
    BIND(SplitSymbols); BIND(UpdateDebugInfoFile); BIND(UpdateDebugInfoFileEx); BIND(ReBaseImage64);
    __typeof__(&SymSrvGetFileIndexInfo) index = (void *)GetProcAddress(dbg, "SymSrvGetFileIndexInfo");
    BOOL (WINAPI *strip)(PCHAR, PCHAR *, ULONG *) = (void *)GetProcAddress(dll, "RemovePrivateCvSymbolic");
    BOOL (WINAPI *strip_ex)(PCHAR, ULONG, PCHAR *, ULONG *) = (void *)GetProcAddress(dll, "RemovePrivateCvSymbolicEx");
    CHECK(index && strip && strip_ex);
    DWORD cv[] = {
        0x3131424e, 32, 0x71717171, 0x71717171,
        0, 0, 0, 0,
        0x000c0010, 2, 0, 0,
        0x10127, 8, 8, 0xffff012a, 16, 16,
        0x3131424e, 80
    };
    char *filtered = NULL;
    ULONG len = 0xabcd;
    CHECK(!strip_ex((char *)cv, 68, &filtered, &len) && !filtered && len == 0xabcd);
    CHECK(strip((char *)cv, &filtered, &len) && filtered && len == 60);
    CHECK(!memcmp(filtered, "NB11", 4) && filtered[4] == 24 && filtered[28] == 1);
    CHECK(!LocalFree(filtered));
    CHECK(strip_ex((char *)cv, sizeof(cv), &filtered, &len) && filtered && len == 60);
    CHECK(!LocalFree(filtered));

    BYTE image[1024] = {0};
    IMAGE_DOS_HEADER *dos = (void *)image;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 128;
    IMAGE_NT_HEADERS32 *nt = (void *)(image + 128);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_I386;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->FileHeader.TimeDateStamp = 50;
    nt->FileHeader.Characteristics = IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE;
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR32_MAGIC;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    nt->OptionalHeader.SizeOfHeaders = 512;
    nt->OptionalHeader.SectionAlignment = 4096;
    nt->OptionalHeader.FileAlignment = 512;
    nt->OptionalHeader.ImageBase = 0x400000;
    nt->OptionalHeader.SizeOfImage = 8192;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_DEBUG] = (IMAGE_DATA_DIRECTORY){4096, 28};
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_BASERELOC] = (IMAGE_DATA_DIRECTORY){4352, 12};
    DWORD block[] = {4096, 12, 0x3081};
    DWORD addr = 0x401122;
    memcpy(image + 768, block, sizeof(block));
    memcpy(image + 641, &addr, sizeof(addr));
    IMAGE_SECTION_HEADER *sec = IMAGE_FIRST_SECTION(nt);
    strcpy((char *)sec->Name, ".rdata");
    sec->VirtualAddress = 4096;
    sec->SizeOfRawData = sec->Misc.VirtualSize = sec->PointerToRawData = 512;
    sec->Characteristics = IMAGE_SCN_MEM_READ | IMAGE_SCN_CNT_INITIALIZED_DATA;
    IMAGE_DEBUG_DIRECTORY *row = (void *)(image + 512);
    row->Type = IMAGE_DEBUG_TYPE_CODEVIEW;
    row->SizeOfData = 48;
    row->AddressOfRawData = 4160;
    row->PointerToRawData = 576;
    memcpy(image + 576, "RSDS", 4);
    memset(image + 580, 0x5b, 16);
    image[596] = 17;
    strcpy((char *)image + 600, "probe.pdb");

    char temp[MAX_PATH], name[MAX_PATH], output[MAX_PATH] = "untouched";
    CHECK(GetTempPathA(MAX_PATH, temp) && GetTempFileNameA(temp, "dbg", 0, name));
    HANDLE h = CreateFileA(name, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD n = 0;
    CHECK(h != INVALID_HANDLE_VALUE && WriteFile(h, image, sizeof(image), &n, NULL) && n == sizeof(image));
    CHECK(CloseHandle(h));
    CHECK(!p_SplitSymbols(name, NULL, output, 8) && !strcmp(output, "untouched"));
    CHECK(p_SplitSymbols(name, NULL, output, 0));
    SYMSRV_INDEX_INFO info = {0};
    info.sizeofstruct = sizeof(info);
    CHECK(index(name, &info, 0) && info.stripped && !strcmp(info.dbgfile, strrchr(output, '\\') + 1));
    CHECK(index(output, &info, 0) && !strcmp(info.pdbfile, "probe.pdb") && info.age == 17);
    ULONG old_size = 0, new_size = 0;
    ULONG64 old = 0, base = 0x210000;
    CHECK(p_ReBaseImage64(name, NULL, TRUE, FALSE, FALSE, 0, &old_size, &old, &new_size, &base, 70));
    CHECK(old == 0x400000 && old_size == 8192 && new_size == old_size);
    h = CreateFileA(name, GENERIC_READ, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE && ReadFile(h, image, sizeof(image), &n, NULL) && n == sizeof(image));
    CHECK(CloseHandle(h));
    memcpy(&addr, image + 641, sizeof(addr));
    CHECK(addr == 0x211122 && nt->OptionalHeader.ImageBase == base && nt->FileHeader.TimeDateStamp == 70);
    IMAGE_SEPARATE_DEBUG_HEADER separate;
    h = CreateFileA(output, GENERIC_READ, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE && ReadFile(h, &separate, sizeof(separate), &n, NULL) && n == sizeof(separate));
    CHECK(CloseHandle(h));
    CHECK(separate.ImageBase == base && separate.TimeDateStamp == 70 && separate.CheckSum == nt->OptionalHeader.CheckSum);
    CHECK(index(output, &info, 0) && !strcmp(info.pdbfile, "probe.pdb") && info.age == 17);
    CHECK(nt->FileHeader.Characteristics & IMAGE_FILE_DEBUG_STRIPPED);
    nt->FileHeader.TimeDateStamp = 51;
    nt->OptionalHeader.CheckSum = 23;
    char result[MAX_PATH] = {0};
    CHECK(p_UpdateDebugInfoFile(name, NULL, result, nt) && !strcmp(output, result));
    nt->OptionalHeader.CheckSum = 28;
    CHECK(p_UpdateDebugInfoFileEx(name, NULL, result, nt, 42) && GetLastError() == ERROR_INVALID_DATA);
    h = CreateFileA(output, GENERIC_READ, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE && ReadFile(h, &separate, sizeof(separate), &n, NULL) && n == sizeof(separate));
    CHECK(CloseHandle(h) && DeleteFileA(name) && DeleteFileA(output));
    CHECK(separate.Signature == IMAGE_SEPARATE_DEBUG_SIGNATURE && (separate.Flags & IMAGE_SEPARATE_DEBUG_MISMATCH));
    CHECK(separate.TimeDateStamp == 51 && separate.CheckSum == 28);
    puts("PASS aux_symbols");
    return 0;
}
