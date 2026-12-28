#define PROBE_STRIPPED_DBG 1
#define PROBE_GSI_OMAP 1
#define PROBE_GSI_STATIC 1
// Self-contained Win64 bridge probe for logical modules and borrowed PE files.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <dbghelp.h>

_Static_assert(offsetof(IMAGEHLP_MODULE64, BaseOfImage) == 8, "Win64 module base");
_Static_assert(offsetof(IMAGEHLP_MODULE64, SymType) == 32, "Win64 symbol kind");
_Static_assert(offsetof(SYMBOL_INFO, Address) == 56, "Win64 symbol address");
_Static_assert(sizeof(MODLOAD_DATA) == 24 && offsetof(MODLOAD_DATA, data) == 8, "Win64 module data");
#define BIND(name)                                                   \
    __typeof__(&name) p_##name = (void *)GetProcAddress(dbg, #name); \
    CHECK(p_##name)
#define BASE UINT64_C(0x1a3200000)

static void make_image(BYTE *bytes) {
    // A single data section with a direct public and a forwarded name.
    memset(bytes, 0, 1024);
    IMAGE_DOS_HEADER *dos = (void *)bytes;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x80;
    IMAGE_NT_HEADERS64 *nt = (void *)(bytes + dos->e_lfanew);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.TimeDateStamp = 0x5531469a;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(IMAGE_OPTIONAL_HEADER64);
    nt->FileHeader.Characteristics = IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE;
    IMAGE_OPTIONAL_HEADER64 *opt = &nt->OptionalHeader;
    opt->Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    opt->ImageBase = BASE;
    opt->SectionAlignment = 0x1000;
    opt->FileAlignment = 0x200;
    opt->SizeOfHeaders = 0x200;
    opt->SizeOfImage = 0x2000;
    opt->CheckSum = 0x76543210;
    opt->NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    opt->DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT].VirtualAddress = 0x1000;
    opt->DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT].Size = 0xa0;
    IMAGE_SECTION_HEADER *sec = IMAGE_FIRST_SECTION(nt);
    memcpy(sec->Name, ".rdata", 6);
    sec->Misc.VirtualSize = sec->SizeOfRawData = sec->PointerToRawData = 0x200;
    sec->VirtualAddress = 0x1000;
    sec->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;
    IMAGE_EXPORT_DIRECTORY *dir = (void *)(bytes + 0x200);
    dir->Name = 0x1030;
    dir->Base = 1;
    dir->NumberOfFunctions = dir->NumberOfNames = 2;
    dir->AddressOfFunctions = 0x1040;
    dir->AddressOfNames = 0x1048;
    dir->AddressOfNameOrdinals = 0x1050;
    const DWORD entries[] = {0x1100, 0x1080, 0x1060, 0x1070, 0x00010000};
    memcpy(bytes + 0x240, entries, sizeof(entries));
    memcpy(bytes + 0x230, "probe.dll", 10);
    memcpy(bytes + 0x260, "Echo", 5);
    memcpy(bytes + 0x270, "Other", 6);
    memcpy(bytes + 0x280, "kernel32.Sleep", 15);
}

// A private MSF7 fixture with PSI and symbol streams and no line records.
// Hash offsets are one-based while the address map uses zero-based offsets.
enum { PAGE_SIZE_PDB = 1024 };
static BYTE fixture[11 * PAGE_SIZE_PDB];
static void dword(BYTE *dst, DWORD n) {
    memcpy(dst, &n, sizeof(n));
}
static void word(BYTE *dst, WORD n) {
    memcpy(dst, &n, sizeof(n));
}
static void make_pdb(void) {
    const DWORD dir[] = {7, 0, 28, 0, 76, 592, 48, 40, 3, 4, 5, 6, 7};
    const int block = PAGE_SIZE_PDB;
    BYTE *b = fixture;
    memcpy(b,
           "Microsoft C/C++ MSF 7.00\r\n\x1a"
           "DS\0\0\0",
           32);
    dword(b + 32, block);
    dword(b + 40, 8);
    dword(b + 44, sizeof(dir));
    dword(b + 52, 1);
    dword(b + block, 2);
    memcpy(b + 2 * block, dir, sizeof(dir));
    BYTE *info = b + 3 * block, *dbi = b + 4 * block;
    dword(info, 20000404);
    dword(info + 8, 7);
    memset(info + 12, 0x51, 16);
    dword(dbi, UINT32_MAX);
    dword(dbi + 4, 19990903);
    dword(dbi + 8, 7);
    word(dbi + 16, 4);
    word(dbi + 20, 5);
    dword(dbi + 48, 12);
    word(dbi + 58, 0x8664);
    memset(dbi + 64, 0xff, 10);
    word(dbi + 74, 6);
    BYTE *psi = b + 5 * block, *hash = psi + 28;
    dword(psi, 556);
    dword(psi + 4, 8);
    const DWORD records[] = {UINT32_MAX, 0xf12f091a, 16, 524, 1, 1, 29, 1, 3};
    memcpy(hash, records, sizeof(records));
    dword(psi + 580, 12);
    dword(psi + 584, 28);
    BYTE *symbols = b + 6 * block, *sec = b + 7 * block;
    word(symbols, 26);
    word(symbols + 2, 0x110e);
    dword(symbols + 8, 0x258);
    word(symbols + 12, 1);
    memcpy(symbols + 14, "SharedData", 11);
    word(symbols + 28, 18);
    word(symbols + 30, 0x110e);
    dword(symbols + 32, 2);
    dword(symbols + 36, 0x240);
    word(symbols + 40, 1);
    memcpy(symbols + 42, "Echo", 5);
    dword(sec + 8, 0x600);
    dword(sec + 12, 0x1000);
    dword(sec + 16, 0x600);
}

static void add_globals(void) {
    const DWORD dir[] = {9, 0, 28, 80, 144, 592, 96, 40, 556, 52, 3, 8, 4, 5, 6, 7, 9, 10};
    const int block = PAGE_SIZE_PDB;
    BYTE *b = fixture, *dbi = b + 4 * block, *symbols = b + 6 * block;
    BYTE *tpi = b + 8 * block, *gsi = b + 9 * block, *mod = b + 10 * block;
    dword(b + 40, 11);
    dword(b + 44, sizeof(dir));
    memcpy(b + 2 * block, dir, sizeof(dir));

    // Module one has 52 bytes of CodeView symbols and no line records.
    memcpy(dbi + 132, dbi + 64, 12);
    memset(dbi + 64, 0, 68);
    word(dbi + 12, 7);
    dword(dbi + 24, 68);
    word(dbi + 98, 8);
    dword(dbi + 100, 52);
    memcpy(dbi + 128, "m\0m", 4);

    // LF_ARGLIST and LF_PROCEDURE describe int Echo(void).
    const DWORD header[] = {20040203, 56, 0x1000, 0x1002, 24};
    memcpy(tpi, header, sizeof(header));
    word(tpi + 56, 6);
    word(tpi + 58, 0x1201);
    word(tpi + 64, 14);
    word(tpi + 66, 0x1008);
    dword(tpi + 68, 0x74);
    dword(tpi + 76, 0x1000);

    // S_PROCREF points into the module stream. S_GDATA32 carries its
    // segment and offset directly.
    memcpy(gsi, b + 5 * block + 28, 556);
    dword(gsi + 16, 49);
    dword(gsi + 24, 69);
    BYTE *ref = symbols + 48, *data = symbols + 68, *proc = mod + 4;
    word(ref, 18);
    word(ref + 2, 0x1125);
    dword(ref + 8, 4);
    word(ref + 12, 1);
    memcpy(ref + 14, "Echo", 5);
    word(data, 26);
    word(data + 2, 0x110d);
    dword(data + 4, 0x74);
    dword(data + 8, 0x258);
    word(data + 12, 1);
    memcpy(data + 14, "SharedData", 11);
    dword(mod, 4);
    word(proc, 42);
    word(proc + 2, 0x1110);
    dword(proc + 8, 48);
    dword(proc + 16, 16);
    dword(proc + 28, 0x1001);
    dword(proc + 32, 0x240);
    word(proc + 36, 1);
    memcpy(proc + 39, "Echo", 5);
    word(mod + 48, 2);
    word(mod + 50, 6);
}

int main(void) {
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    CHECK(dbg);
    BIND(SymInitialize);
    BIND(SymCleanup);
    BIND(SymSetOptions);
    BIND(SymGetOptions);
    BIND(SymLoadModuleEx);
    BIND(SymLoadModuleExW);
    BIND(SymUnloadModule64);
    BIND(SymGetModuleBase64);
    BIND(SymGetModuleInfo64);
    BIND(SymAddSymbol);
    BIND(SymFromName);
    BIND(SymGetTypeInfo);
    IMAGEHLP_MODULE64 info = {0};
    info.SizeOfStruct = sizeof(info);
    HANDLE session = (HANDLE)&info;
    CHECK(!p_SymLoadModuleEx(session, NULL, "mod", NULL, BASE, 0x4000, NULL, SLMFLAG_VIRTUAL));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(p_SymInitialize(session, ".", FALSE));
    DWORD old = p_SymGetOptions();
    p_SymSetOptions(0);
    CHECK(p_SymLoadModuleExW(session, NULL, L"Temp.DLL", L"alt", BASE, 0x4000, NULL, SLMFLAG_VIRTUAL) ==
          BASE);
    CHECK(p_SymGetModuleInfo64(session, BASE + 1, &info));
    CHECK(info.BaseOfImage == BASE && info.ImageSize == 0x4000 && info.SymType == SymVirtual);
    CHECK(!strcmp(info.ModuleName, "temp") && !strcmp(info.ImageName, "Temp.DLL"));
    CHECK(p_SymAddSymbol(session, BASE, "Test", BASE + 4, 8, 0));
    SYMBOL_INFO_PACKAGE sym = {0};
    sym.si.SizeOfStruct = sizeof(SYMBOL_INFO);
    sym.si.MaxNameLen = MAX_SYM_NAME;
    CHECK(p_SymFromName(session, "alt!Test", &sym.si) && sym.si.Address == BASE + 4);
    SetLastError(123);
    CHECK(!p_SymLoadModuleEx(session, NULL, "absent", NULL, BASE, 0, NULL, 0));
    CHECK(GetLastError() == ERROR_SUCCESS);
    CHECK(p_SymLoadModuleEx(session, NULL, "inner", NULL, BASE + 0x2000, 0x100, NULL, SLMFLAG_VIRTUAL) ==
          BASE + 0x2000);
    CHECK(!p_SymGetModuleBase64(session, BASE));
    CHECK(!p_SymFromName(session, "alt!Test", &sym.si));
    CHECK(p_SymUnloadModule64(session, BASE + 0x2000));

    WCHAR temp[MAX_PATH], file[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, temp) && GetTempFileNameW(temp, L"dhm", 0, file));
    HANDLE h =
        CreateFileW(file, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    BYTE bytes[1024] __attribute__((aligned(8)));
    make_image(bytes);
    DWORD n = 0;
    CHECK(WriteFile(h, bytes, sizeof(bytes), &n, NULL) && n == sizeof(bytes));
    LARGE_INTEGER pos, delta;
    delta.QuadPart = 29;
    CHECK(SetFilePointerEx(h, delta, NULL, FILE_BEGIN));
    CHECK(p_SymLoadModuleEx(session, h, "probe.dll", "alt", 0, 0, NULL, 0) == BASE);
    delta.QuadPart = 0;
    CHECK(SetFilePointerEx(h, delta, &pos, FILE_CURRENT) && pos.QuadPart == 29);
    CHECK(CloseHandle(h));
    CHECK(p_SymGetModuleInfo64(session, BASE, &info) && info.SymType == SymExport && info.NumSyms == 1);
    CHECK(info.ImageSize == 0x2000 && info.TimeDateStamp == 0x5531469a && info.CheckSum == 0x76543210);
    CHECK(p_SymFromName(session, "alt!Echo", &sym.si) && sym.si.Address == BASE + 0x1100);
    CHECK(!p_SymFromName(session, "probe!Other", &sym.si));
    CHECK(!p_SymLoadModuleExW(session, NULL, file, NULL, 0, 0, NULL, 0));
    CHECK(GetLastError() == ERROR_INVALID_ADDRESS);
    CHECK(p_SymUnloadModule64(session, BASE));
    CHECK(p_SymLoadModuleExW(session, NULL, file, L"alt", BASE, 0, NULL, 4) == BASE);
    CHECK(!p_SymFromName(session, "alt!Echo", &sym.si));
    CHECK(p_SymGetModuleInfo64(session, BASE, &info) && info.SymType == SymNone);
    CHECK(DeleteFileW(file) && p_SymUnloadModule64(session, BASE));

    CHECK(GetTempFileNameW(temp, L"dhp", 0, file));
    make_pdb();
    h = CreateFileW(file, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(h, fixture, 8 * PAGE_SIZE_PDB, &n, NULL) && n == 8 * PAGE_SIZE_PDB);
    CHECK(CloseHandle(h));
    p_SymSetOptions(SYMOPT_PUBLICS_ONLY);
    CHECK(p_SymLoadModuleExW(session, NULL, file, L"scope", BASE, 0x2000, NULL, 0) == BASE);
    CHECK(p_SymGetModuleInfo64(session, BASE, &info) && info.SymType == SymPdb);
    CHECK(info.PdbAge == 7 && !info.PdbUnmatched && info.NumSyms == 2);
    CHECK(p_SymFromName(session, "scope!Echo", &sym.si));
    CHECK(sym.si.Address == BASE + 0x1240 && sym.si.Flags == 0x00400000);
    CHECK(p_SymFromName(session, "scope!SharedData", &sym.si));
    CHECK(sym.si.Address == BASE + 0x1258 && sym.si.Flags == 0);
    CHECK(p_SymUnloadModule64(session, BASE));

    // A caller-provided identity stays exact even if LOAD_ANYTHING is on.
    BYTE guid_age[21] = {0};
    memset(guid_age + 1, 0x51, 16);
    dword(guid_age + 17, 8);
    MODLOAD_DATA data = {sizeof(MODLOAD_DATA), 3, guid_age + 1, 20, 0};
    p_SymSetOptions(SYMOPT_LOAD_ANYTHING | SYMOPT_PUBLICS_ONLY);
    CHECK(!p_SymLoadModuleExW(session, NULL, file, L"checked", BASE, 0x2000, &data, 0));
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    dword(guid_age + 17, 7);
    CHECK(p_SymLoadModuleExW(session, NULL, file, L"checked", BASE, 0x2000, &data, 0) == BASE);
    CHECK(p_SymFromName(session, "checked!Echo", &sym.si) && sym.si.Address == BASE + 0x1240);
    CHECK(p_SymUnloadModule64(session, BASE));

    // A CV-only synthetic module uses just the basename of the record.
    char cv_name[MAX_PATH], logical[MAX_PATH + 8];
    CHECK(WideCharToMultiByte(CP_ACP, 0, file, -1, cv_name, MAX_PATH, NULL, NULL));
    sprintf(logical, "%s.dll", cv_name);
    BYTE block[1 + 40 + 24 + MAX_PATH] = {0}, *payload = block + 1;
    DWORD count = 24 + (DWORD)strlen(cv_name) + 1;
    dword(payload, 40);
    dword(payload + 8, count);
    dword(payload + 32, 0x12343546);
    dword(payload + 36, 0x2000);
    memcpy(payload + 40, "RSDS", 4);
    memset(payload + 44, 0x51, 16);
    dword(payload + 60, 7);
    memcpy(payload + 64, cv_name, count - 24);
    data.ssig = 2;
    data.data = payload;
    data.size = 40 + count;
    payload[12] = 1;
    CHECK(!p_SymLoadModuleEx(session, NULL, logical, "cv", BASE, 0x2000, &data, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    payload[12] = 0;
    BYTE odd[1 + sizeof(data)];
    memcpy(odd + 1, &data, sizeof(data));
    CHECK(p_SymLoadModuleEx(session, NULL, logical, "cv", BASE, 0x2000, (void *)(odd + 1), 0) == BASE);
    memset(payload, 0xa5, data.size);
    CHECK(p_SymGetModuleInfo64(session, BASE, &info) && info.SymType == SymPdb);
    CHECK(info.TimeDateStamp == 0x12343546 && info.PdbAge == 7 && !info.PdbUnmatched);
    CHECK(p_SymFromName(session, "cv!Echo", &sym.si) && sym.si.Address == BASE + 0x1240);
    CHECK(p_SymUnloadModule64(session, BASE));

    add_globals();
    h = CreateFileW(file, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(h, fixture, sizeof(fixture), &n, NULL) && n == sizeof(fixture));
    CHECK(CloseHandle(h));
    const DWORD modes[] = {0, SYMOPT_NO_PUBLICS};
    for (unsigned int i = 0; i < 2; i++) {
        p_SymSetOptions(modes[i]);
        CHECK(p_SymLoadModuleExW(session, NULL, file, L"types", BASE, 0x2000, NULL, 0) == BASE);
        CHECK(p_SymGetModuleInfo64(session, BASE, &info) && info.SymType == SymPdb);
        CHECK(info.TypeInfo && info.NumSyms == 2);
        CHECK(p_SymFromName(session, "types!Echo", &sym.si));
        CHECK(sym.si.Address == BASE + 0x1240 && sym.si.Size == 16);
        CHECK(sym.si.TypeIndex == 0x1001 && sym.si.Tag == 5 && sym.si.Flags == 0x0800);
        DWORD tag = 0;
        CHECK(p_SymGetTypeInfo(session, BASE, sym.si.TypeIndex, TI_GET_SYMTAG, &tag) && tag == 13);
        CHECK(p_SymFromName(session, "types!SharedData", &sym.si));
        CHECK(sym.si.Address == BASE + 0x1258 && sym.si.Size == 4);
        CHECK(sym.si.TypeIndex == 0x74 && sym.si.Tag == 7 && sym.si.Flags == 0x02000000);
        ULONG64 length = 0;
        CHECK(p_SymGetTypeInfo(session, BASE, sym.si.TypeIndex, TI_GET_LENGTH, &length) && length == 4);
        CHECK(p_SymUnloadModule64(session, BASE));
    }
#ifdef PROBE_STRIPPED_DBG
    // The image, separate DBG and PDB reside in the same guest directory.
    // Neither build-machine paths nor an installed debugger are required.
    WCHAR image[MAX_PATH], separate[MAX_PATH];
    CHECK(GetTempFileNameW(temp, L"dhs", 0, image));
    size_t chars = wcslen(file);
    CHECK(chars + 5 <= MAX_PATH);
    memcpy(separate, file, chars * sizeof(WCHAR));
    memcpy(separate + chars, L".dbg", 5 * sizeof(WCHAR));
    const WCHAR *leaf = separate;
    for (const WCHAR *p = separate; *p; ++p)
        if (*p == L'\\' || *p == L'/')
            leaf = p + 1;
    DWORD name_bytes = (DWORD)(wcslen(leaf) + 1) * sizeof(WCHAR);
    CHECK(12 + name_bytes <= sizeof(bytes) - 0x340);
    make_image(bytes);
    IMAGE_NT_HEADERS64 *nt = (void *)(bytes + 0x80);
    nt->FileHeader.Characteristics |= IMAGE_FILE_DEBUG_STRIPPED;
    IMAGE_FIRST_SECTION(nt)->Misc.VirtualSize = 0x600;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_DEBUG].VirtualAddress = 0x1110;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_DEBUG].Size = 28;
    IMAGE_DEBUG_DIRECTORY *entry = (void *)(bytes + 0x310);
    entry->Type = IMAGE_DEBUG_TYPE_MISC;
    entry->SizeOfData = 12 + name_bytes;
    entry->AddressOfRawData = 0x1140;
    entry->PointerToRawData = 0x340;
    dword(bytes + 0x340, 1);
    dword(bytes + 0x344, 12 + name_bytes);
    bytes[0x348] = 1;
    memcpy(bytes + 0x34c, leaf, name_bytes);
    h = CreateFileW(image, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(h, bytes, sizeof(bytes), &n, NULL) && n == sizeof(bytes));
    CHECK(CloseHandle(h));

    BYTE external[128 + MAX_PATH] = {0};
    memcpy(external, "DI", 2);
    word(external + 4, IMAGE_FILE_MACHINE_AMD64);
    dword(external + 20, 0x2000);
    dword(external + 32, 28);
    dword(external + 60, IMAGE_DEBUG_TYPE_CODEVIEW);
    dword(external + 64, count);
    dword(external + 72, 76);
    memcpy(external + 76, "RSDS", 4);
    memset(external + 80, 0x51, 16);
    dword(external + 96, 7);
    memcpy(external + 100, cv_name, count - 24);
    p_SymSetOptions(SYMOPT_NO_PUBLICS | SYMOPT_LOAD_ANYTHING);
    for (int valid = 0; valid <= 1; valid++) {
        dword(external + 8, valid ? nt->FileHeader.TimeDateStamp : 0);
        h = CreateFileW(separate, GENERIC_WRITE, 0, NULL, valid ? OPEN_EXISTING : CREATE_NEW,
                        FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h != INVALID_HANDLE_VALUE);
        CHECK(WriteFile(h, external, sizeof(external), &n, NULL) && n == sizeof(external));
        CHECK(CloseHandle(h));
        CHECK(p_SymLoadModuleExW(session, NULL, image, L"chain", BASE, 0x1400, NULL, 0) == BASE);
        CHECK(p_SymGetModuleInfo64(session, BASE, &info));
        CHECK(info.ImageSize == 0x1400 && info.TimeDateStamp == nt->FileHeader.TimeDateStamp);
        if (valid) {
            CHECK(info.SymType == SymPdb && info.NumSyms == 2 && info.PdbAge == 7);
            CHECK(!info.PdbUnmatched && !info.DbgUnmatched);
            CHECK(p_SymFromName(session, "chain!Echo", &sym.si));
            CHECK(sym.si.Address == BASE + 0x1240 && sym.si.TypeIndex == 0x1001);
        } else {
            CHECK(info.SymType == SymNone && !p_SymFromName(session, "chain!Echo", &sym.si));
        }
        CHECK(p_SymUnloadModule64(session, BASE));
    }
    CHECK(DeleteFileW(image) && DeleteFileW(separate));
#endif
#ifdef PROBE_GSI_STATIC
    // GSI-indexed file-static data has no GLOBAL/LOCAL flag. A
    // CV_PFLAG_NEVER procedure additionally sets FUNC_NO_RETURN.
    word(fixture + 6 * PAGE_SIZE_PDB + 70, 0x110c);
    fixture[10 * PAGE_SIZE_PDB + 42] = 8;
    h = CreateFileW(file, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(h, fixture, sizeof(fixture), &n, NULL) && n == sizeof(fixture));
    CHECK(CloseHandle(h));
    p_SymSetOptions(SYMOPT_NO_PUBLICS);
    CHECK(p_SymLoadModuleExW(session, NULL, file, L"private", BASE, 0x2000, NULL, 0) == BASE);
    CHECK(p_SymFromName(session, "private!Echo", &sym.si));
    CHECK(sym.si.Flags == 0x00100800 && sym.si.Tag == 5);
    CHECK(p_SymFromName(session, "private!SharedData", &sym.si));
    CHECK(sym.si.Flags == 0 && sym.si.Tag == 7 && sym.si.Size == 4);
    CHECK(p_SymUnloadModule64(session, BASE));
#endif
#ifdef PROBE_GSI_OMAP
    BIND(SymGetTypeFromName);
    memset(fixture, 0, sizeof(fixture));
    make_pdb();
    add_globals();
    const int page = PAGE_SIZE_PDB;
    static BYTE mapped[14 * PAGE_SIZE_PDB];
    memcpy(mapped, fixture, sizeof(fixture));
    const DWORD dir[] = {12, 0, 28, 80, 154, 592, 96, 40, 556, 52, 32, 24,
                         40, 3, 8,  4,  5,   6,   7,  9,  10,  11, 12, 13};
    dword(mapped + 40, 14);
    dword(mapped + 44, sizeof(dir));
    memcpy(mapped + 2 * page, dir, sizeof(dir));
    BYTE *dbi = mapped + 4 * page;
    dword(dbi + 48, 22);
    memset(dbi + 132, 0xff, 22);
    word(dbi + 138, 9);
    word(dbi + 140, 10);
    word(dbi + 142, 6);
    word(dbi + 152, 11);
    memcpy(mapped + 13 * page, mapped + 7 * page, 40);
    dword(mapped + 13 * page + 12, 0x6000);
    const DWORD to_src[] = {0x1100, 0x6200, 0x1150, 0, 0x1440, 0x6250, 0x14f0, 0};
    const DWORD from_src[] = {0x6200, 0x1100, 0x6250, 0x1440, 0x6300, 0};
    memcpy(mapped + 11 * page, to_src, sizeof(to_src));
    memcpy(mapped + 12 * page, from_src, sizeof(from_src));
    for (int test = 0; test < 4; ++test) {
        // Confirm ordinary typing, PSI alone, a split inverse, and
        // type-only S_UDT aliases outside the image symbol table.
        dword(mapped + 11 * page + 8, test == 2 ? 0x1148 : 0x1150);
        if (test == 3) {
            BYTE *alias = mapped + 6 * page + 68;
            memset(alias + 2, 0, 26);
            word(alias + 2, 0x1108);
            dword(alias + 4, 0x22);
            memcpy(alias + 8, "Cache::ItemCount", 17);
        }
        p_SymSetOptions(test == 0 ? 0 : test == 1 ? SYMOPT_PUBLICS_ONLY : SYMOPT_NO_PUBLICS);
        h = CreateFileW(file, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(h != INVALID_HANDLE_VALUE);
        CHECK(WriteFile(h, mapped, sizeof(mapped), &n, NULL) && n == sizeof(mapped));
        CHECK(CloseHandle(h));
        CHECK(p_SymLoadModuleExW(session, NULL, file, L"mapped", BASE, 0x2000, NULL, 0) == BASE);
        if (test == 2) {
            CHECK(!p_SymFromName(session, "mapped!Echo", &sym.si));
        } else {
            CHECK(p_SymFromName(session, "mapped!Echo", &sym.si));
            CHECK(sym.si.Address == BASE + 0x1140);
            CHECK(sym.si.Flags == (test == 1 ? 0x00400000 : 0x800));
        }
        if (test == 3) {
            CHECK(!p_SymFromName(session, "mapped!Cache::ItemCount", &sym.si));
            CHECK(p_SymGetTypeFromName(session, BASE, "Cache::ItemCount", &sym.si));
            CHECK(sym.si.Size == 4 && sym.si.Tag == 17 && sym.si.TypeIndex == sym.si.info);
            DWORD target = 0;
            CHECK(p_SymGetTypeInfo(session, BASE, sym.si.TypeIndex, TI_GET_TYPEID, &target));
            CHECK(target == 0x22);
        } else {
            CHECK(p_SymFromName(session, "mapped!SharedData", &sym.si));
            CHECK(sym.si.Address == BASE + 0x1448);
        }
        CHECK(p_SymUnloadModule64(session, BASE));
    }
#endif
    CHECK(DeleteFileW(file));
    p_SymSetOptions(old);
    CHECK(p_SymCleanup(session) && FreeLibrary(dbg));
    puts("PASS dbg_module");
    return 0;
}
