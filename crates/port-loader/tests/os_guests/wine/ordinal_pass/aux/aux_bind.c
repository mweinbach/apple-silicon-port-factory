// Temporary data-only PE fixtures. No DLL is mapped into the process.
#undef _WIN32_WINNT
#include "check.h"
#include <imagehlp.h>

static char client[MAX_PATH], peer[MAX_PATH], *leaf;
static unsigned calls;
static BOOL cancel, valid = TRUE;
static BOOL WINAPI report(IMAGEHLP_STATUS_REASON why, PCSTR name, PCSTR dll, ULONG_PTR va, ULONG_PTR arg) {
    valid &= !strcmp(name, client);
    if (!calls) valid &= why == BindImportModule && !strcmp(dll, leaf) && !va && !arg;
    else {
        valid &= why == BindImportProcedure && !strcmp(dll, peer) && arg != 0;
        if (arg && calls == 1) valid &= !strcmp((char *)arg, "Sample") && va == 0x260001020ULL;
        if (arg && calls == 2) valid &= !strcmp((char *)arg, "Ordinal17") && va == 0x260001010ULL;
    }
    if (++calls == 3 && cancel) {
        SetLastError(ERROR_CANCELLED);
        return FALSE;
    }
    return TRUE;
}

static unsigned forwarded;
static BOOL WINAPI inspect(IMAGEHLP_STATUS_REASON reason, PCSTR name, PCSTR dll, ULONG_PTR va, ULONG_PTR arg) {
    valid &= !strcmp(name, client);
    switch (reason) {
    case BindImportModule:
        valid &= !forwarded && !strcmp(leaf, dll);
        break;
    case BindImportProcedure64:
        valid &= !strcmp(dll, peer) && arg != 0;
        break;
    case BindForwarder64:
        valid &= arg && !strcmp((char *)arg, "Ordinal17") && va == 0x2b0001010ULL;
        break;
    case BindImageComplete: {
        IMAGE_BOUND_IMPORT_DESCRIPTOR *records = (void *)va;
        valid &= records && records->TimeDateStamp == 0xabcd && records->NumberOfModuleForwarderRefs == 1;
        if (records) {
            valid &= !strcmp((char *)records + records->OffsetModuleName, leaf);
            valid &= records[1].TimeDateStamp == 0x9876 && !records[2].TimeDateStamp;
            records->TimeDateStamp = 0; /* This must be an independent callback copy. */
        }
        break;
    }
    default:
        valid = FALSE;
    }
    ++forwarded;
    return TRUE;
}

static IMAGE_NT_HEADERS64 *fixture(BYTE *bytes, DWORD slot, DWORD size) {
    IMAGE_DOS_HEADER *dos = (void *)bytes;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 128;
    IMAGE_NT_HEADERS64 *nt = (void *)(bytes + 128);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.TimeDateStamp = 0xabcd;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->FileHeader.Characteristics = IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE;
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.SizeOfImage = 8192;
    nt->OptionalHeader.SizeOfHeaders = 512;
    nt->OptionalHeader.ImageBase = 0x260000000ULL;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    nt->OptionalHeader.DataDirectory[slot] = (IMAGE_DATA_DIRECTORY){0x1040, size};
    IMAGE_SECTION_HEADER *sec = IMAGE_FIRST_SECTION(nt);
    strcpy((char *)sec->Name, ".data");
    sec->VirtualAddress = 4096;
    sec->PointerToRawData = sec->SizeOfRawData = sec->Misc.VirtualSize = 512;
    sec->Characteristics = IMAGE_SCN_MEM_READ | IMAGE_SCN_CNT_INITIALIZED_DATA;
    return nt;
}

static BOOL file_io(const char *name, BYTE *bytes, BOOL put) {
    HANDLE h = CreateFileA(name, put ? GENERIC_WRITE : GENERIC_READ, 0, NULL, OPEN_EXISTING,
                           FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD n = 0;
    BOOL ok = put ? WriteFile(h, bytes, 1024, &n, NULL) : ReadFile(h, bytes, 1024, &n, NULL);
    return CloseHandle(h) && ok && n == 1024;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"imagehlp.dll");
    CHECK(dll);
    __typeof__(&BindImage) bind = (void *)GetProcAddress(dll, "BindImage");
    __typeof__(&BindImageEx) bind_ex = (void *)GetProcAddress(dll, "BindImageEx");
    CHECK(bind && bind_ex);
    char temp[MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, temp) && GetTempFileNameA(temp, "imp", 0, client));
    CHECK(GetTempFileNameA(temp, "exp", 0, peer));
    leaf = strrchr(peer, '\\');
    CHECK(leaf && strlen(++leaf) < 64);
    BYTE a[1024] = {0}, b[1024] = {0}, out[1024] = {0};
    fixture(a, IMAGE_DIRECTORY_ENTRY_IMPORT, 40)->OptionalHeader.ImageBase = 0x180000000ULL;
    IMAGE_IMPORT_DESCRIPTOR *imp = (void *)(a + 0x240);
    imp->OriginalFirstThunk = 0x1080;
    imp->FirstThunk = 0x10a0;
    imp->Name = 0x1100;
    ULONG64 thunks[] = {0x10c0, IMAGE_ORDINAL_FLAG64 | 17, 0};
    memcpy(a + 0x280, thunks, sizeof(thunks));
    memcpy(a + 0x2a0, thunks, sizeof(thunks));
    strcpy((char *)a + 0x2c2, "Sample");
    strcpy((char *)a + 0x300, leaf);
    fixture(b, IMAGE_DIRECTORY_ENTRY_EXPORT, 0x100);
    IMAGE_EXPORT_DIRECTORY *exp = (void *)(b + 0x240);
    exp->Base = 17;
    exp->NumberOfFunctions = 2;
    exp->NumberOfNames = 1;
    exp->AddressOfFunctions = 0x1080;
    exp->AddressOfNames = 0x1088;
    exp->AddressOfNameOrdinals = 0x108c;
    DWORD functions[] = {0x1010, 0x1020, 0x1090, 1};
    memcpy(b + 0x280, functions, sizeof(functions));
    strcpy((char *)b + 0x290, "Sample");
    CHECK(file_io(client, a, TRUE) && file_io(peer, b, TRUE));
    CHECK(bind_ex(BIND_ALL_IMAGES | BIND_NO_UPDATE | BIND_NO_BOUND_IMPORTS, client, temp, NULL, report));
    CHECK(calls == 3 && valid);
    calls = 0;
    cancel = TRUE;
    CHECK(!bind_ex(0, client, temp, NULL, report) && GetLastError() == ERROR_CANCELLED);
    CHECK(calls == 3 && valid && file_io(client, out, FALSE) && !memcmp(out, a, sizeof(a)));
    CHECK(bind(client, temp, NULL) && file_io(client, out, FALSE));
    memcpy(thunks, out + 0x2a0, sizeof(thunks));
    CHECK(thunks[0] == 0x260001020ULL && thunks[1] == 0x260001010ULL && !thunks[2]);
    CHECK(!memcmp(a + 0x280, out + 0x280, sizeof(thunks)));
    CHECK(((IMAGE_IMPORT_DESCRIPTOR *)(out + 0x240))->TimeDateStamp == 0xffffffff);
    /* Rebind the same input after a dependency changes to an ordinal forwarder. */
    char target[MAX_PATH], final[MAX_PATH];
    CHECK(GetTempFileNameA(temp, "fwd", 0, target) && strlen(target) + 4 < MAX_PATH);
    char *suffix = strrchr(target, '.');
    CHECK(suffix);
    *suffix = 0;
    snprintf(final, MAX_PATH, "%s.dll", target);
    char *terminal = strrchr(target, '\\');
    CHECK(terminal && strlen(++terminal) < 40);
    snprintf((char *)b + 0x2b0, 48, "%s.#17", terminal);
    *suffix = '.';
    CHECK(MoveFileA(target, final));
    BYTE destination[1024];
    memcpy(destination, b, sizeof(destination));
    IMAGE_NT_HEADERS64 *nt = (void *)(destination + 128);
    nt->OptionalHeader.ImageBase = 0x2b0000000ULL;
    nt->FileHeader.TimeDateStamp = 0x9876;
    functions[1] = 0x10b0;
    memcpy(b + 0x280, functions, sizeof(functions));
    CHECK(file_io(peer, b, TRUE) && file_io(final, destination, TRUE));
    CHECK(bind_ex(BIND_REPORT_64BIT_VA, client, temp, NULL, inspect));
    CHECK(valid && forwarded == 5 && file_io(client, out, FALSE));
    memcpy(thunks, out + 0x2a0, sizeof(thunks));
    CHECK(thunks[0] == 0x2b0001010ULL && thunks[1] == 0x260001010ULL && !thunks[2]);
    nt = (void *)(out + 128);
    DWORD offset = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_BOUND_IMPORT].VirtualAddress;
    CHECK(offset + 24 < 512);
    IMAGE_BOUND_IMPORT_DESCRIPTOR *bound = (void *)(out + offset);
    CHECK(bound->TimeDateStamp == 0xabcd && bound->NumberOfModuleForwarderRefs == 1);
    CHECK(bound[1].TimeDateStamp == 0x9876 && !bound[2].TimeDateStamp);
    CHECK(DeleteFileA(final));
    CHECK(!bind(client, temp, NULL) && file_io(client, a, FALSE) && !memcmp(a, out, sizeof(a)));
    CHECK(DeleteFileA(client) && DeleteFileA(peer));
    puts("PASS aux_bind");
    return 0;
}
