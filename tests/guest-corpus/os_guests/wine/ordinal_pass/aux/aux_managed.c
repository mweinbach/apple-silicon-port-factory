#undef _WIN32_WINNT
#include "check.h"
#include <dbghelp.h>

#define BIND(name) __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); CHECK(p_##name)
#define BASE 0x18e000000ULL
#define TOKEN 0x06000001u

/* MinGW's spelling for SYMBOL_INFO.Index differs between SDK releases. */
static DWORD symbol_index(const void *record) {
    DWORD value;
    memcpy(&value, (const BYTE *)record + 24, sizeof(value));
    return value;
}
static void word(BYTE *dst, WORD value) { memcpy(dst, &value, sizeof(value)); }
static void dword(BYTE *dst, DWORD value) { memcpy(dst, &value, sizeof(value)); }
static void stream(BYTE *dst, DWORD offset, DWORD size, const char *name) {
    dword(dst, offset); dword(dst + 4, size); memcpy(dst + 8, name, strlen(name));
}

/* A file-only IL image with one static void method and no native code. */
static BOOL fixture(const char *path) {
    BYTE data[0x600] = {'M', 'Z'};
    dword(data + 60, 0x80);
    IMAGE_NT_HEADERS64 nt = {0};
    nt.Signature = IMAGE_NT_SIGNATURE;
    nt.FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt.FileHeader.NumberOfSections = 1;
    nt.FileHeader.SizeOfOptionalHeader = sizeof(nt.OptionalHeader);
    nt.FileHeader.Characteristics = 0x2022;
    nt.OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt.OptionalHeader.ImageBase = BASE;
    nt.OptionalHeader.SectionAlignment = 0x1000;
    nt.OptionalHeader.FileAlignment = nt.OptionalHeader.SizeOfHeaders = 0x200;
    nt.OptionalHeader.SizeOfImage = 0x2000;
    nt.OptionalHeader.NumberOfRvaAndSizes = 16;
    nt.OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR] = (IMAGE_DATA_DIRECTORY){0x1000, 72};
    memcpy(data + 0x80, &nt, sizeof(nt));
    IMAGE_SECTION_HEADER section = {0};
    memcpy(section.Name, ".text", 5);
    section.Misc.VirtualSize = section.SizeOfRawData = 0x400;
    section.VirtualAddress = 0x1000;
    section.PointerToRawData = 0x200;
    section.Characteristics = 0x60000020;
    memcpy(data + 0x80 + sizeof(nt), &section, sizeof(section));
    BYTE *clr = data + 0x200, *root = data + 0x300;
    dword(clr, 72); dword(clr + 4, 0x50002); dword(clr + 8, 0x1100);
    dword(clr + 12, 0x114); dword(clr + 16, 1);
    clr[0x50] = 6; clr[0x51] = 0x2a;
    memcpy(root, "BSJB", 4); dword(root + 4, 0x10001); dword(root + 12, 12);
    memcpy(root + 16, "v4.0.30319", 10); word(root + 30, 4);
    stream(root + 0x20, 0x60, 0x74, "#~");
    stream(root + 0x2c, 0xd4, 40, "#Strings");
    stream(root + 0x40, 0xfc, 8, "#Blob");
    stream(root + 0x50, 0x104, 16, "#GUID");
    root[0x64] = 2; root[0x67] = 1;
    dword(root + 0x68, 0x45); dword(root + 0x6c, 1);
    dword(root + 0x78, 1); dword(root + 0x7c, 2);
    dword(root + 0x80, 1); dword(root + 0x84, 1);
    word(root + 0x8a, 1); word(root + 0x8c, 1);
    word(root + 0x96, 12); dword(root + 0x9c, 0x10001);
    dword(root + 0xa0, 1); word(root + 0xa4, 21); dword(root + 0xaa, 0x10001);
    dword(root + 0xae, 0x1050); word(root + 0xb4, 0x16);
    word(root + 0xb6, 27); dword(root + 0xb8, 0x10001);
    word(root + 0xce, 33);
    memcpy(root + 0xd4, "\0Sample.dll\0<Module>\0Class\0Probe\0Sample", 40);
    root[0xfd] = 3; root[0x100] = 1; root[0x104] = 1;
    HANDLE h = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD n = 0;
    BOOL ok = WriteFile(h, data, sizeof(data), &n, NULL);
    return CloseHandle(h) && ok && n == sizeof(data);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"dbghelp.dll");
    CHECK(dll);
    BIND(SymInitialize); BIND(SymCleanup); BIND(SymLoadModuleEx); BIND(SymUnloadModule64);
    BIND(SymFromToken); BIND(SymFromTokenW); BIND(SymFromIndex);
    char temp[MAX_PATH], name[MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, temp) && GetTempFileNameA(temp, "il", 0, name) && fixture(name));
    HANDLE key = (HANDLE)(uintptr_t)0x78158;
    CHECK(p_SymInitialize(key, NULL, FALSE));
    CHECK(p_SymLoadModuleEx(key, NULL, name, NULL, BASE, 0, NULL, 0) == BASE);
    SYMBOL_INFO_PACKAGE a = {0};
    a.si.SizeOfStruct = sizeof(a.si); a.si.MaxNameLen = 32;
    CHECK(p_SymFromToken(key, BASE, TOKEN, &a.si));
    CHECK(a.si.Address == BASE + 0x1051 && a.si.ModBase == BASE && a.si.Size == 1);
    CHECK(symbol_index(&a.si) && symbol_index(&a.si) != TOKEN && a.si.NameLen == 5 && !strcmp(a.si.Name, "Probe"));
    CHECK(a.si.Flags == (SYMFLAG_CLR_TOKEN | SYMFLAG_METADATA | SYMFLAG_FUNCTION));
    ULONG index = symbol_index(&a.si);
    struct { SYMBOL_INFOW si; WCHAR tail[32]; } w = {0};
    w.si.SizeOfStruct = sizeof(w.si); w.si.MaxNameLen = 32;
    CHECK(p_SymFromTokenW(key, BASE, TOKEN, &w.si) && !wcscmp(w.si.Name, L"Probe") && symbol_index(&w.si) == index);
    CHECK(p_SymFromIndex(key, BASE, index, &a.si) && a.si.Address == w.si.Address);
    a.si.Address = 7;
    CHECK(!p_SymFromToken(key, BASE, index, &a.si) && a.si.Address == 7);
    CHECK(!p_SymFromToken(key, BASE, TOKEN + 1, &a.si) && a.si.Address == 7);
    CHECK(p_SymUnloadModule64(key, BASE) && !p_SymFromToken(key, BASE, TOKEN, &a.si) && a.si.Address == 7);
    CHECK(p_SymCleanup(key) && DeleteFileA(name));
    puts("PASS aux_managed");
    return 0;
}
