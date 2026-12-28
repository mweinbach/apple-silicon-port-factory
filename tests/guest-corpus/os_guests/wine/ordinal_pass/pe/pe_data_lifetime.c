// Both fixed slots point at live Win32s provider storage. Check the RVA by
// hand, then check a C string and an array containing relocated pointers.
#undef _WIN32_WINNT
#include "check.h"

static void *slot_data(HMODULE h, DWORD ordinal) {
    const BYTE *base = (const BYTE *)h;
    const IMAGE_DOS_HEADER *dos = (const void *)base;
    const IMAGE_NT_HEADERS64 *nt = (const void *)(base + dos->e_lfanew);
    DWORD size = nt->OptionalHeader.SizeOfImage;
    DWORD rva = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT].VirtualAddress;
    if (!rva || rva > size || sizeof(IMAGE_EXPORT_DIRECTORY) > size - rva) return NULL;
    const IMAGE_EXPORT_DIRECTORY *dir = (const void *)(base + rva);
    if (ordinal < dir->Base || ordinal - dir->Base >= dir->NumberOfFunctions ||
        dir->AddressOfFunctions > size ||
        dir->NumberOfFunctions > (size - dir->AddressOfFunctions) / sizeof(DWORD)) return NULL;
    const DWORD *slots = (const void *)(base + dir->AddressOfFunctions);
    rva = slots[ordinal - dir->Base];
    return rva >= size ? (void *)((uintptr_t)h + rva) : NULL;
}

typedef struct { const char *name; unsigned short value; } protocol;
typedef const char *(__cdecl *version_fn)(void);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE resource = LoadLibraryExW(L"w32skrnl.dll", NULL, LOAD_LIBRARY_AS_DATAFILE);
    CHECK(resource);
    SetLastError(0xabc);
    CHECK(!GetProcAddress(resource, "_lmaUserBase") && GetLastError() == ERROR_PROC_NOT_FOUND);
    CHECK(FreeLibrary(resource));

    HMODULE h = LoadLibraryW(L"w32skrnl.dll");
    CHECK(is_port_builtin(h));
    HMODULE second = LoadLibraryA("W32SKRNL.DLL");
    CHECK(second == h);
    volatile uintptr_t *user = (void *)GetProcAddress(h, "_lmaUserBase");
    volatile uintptr_t *other = (void *)GetProcAddress(h, "WIN32SYSDLL");
    volatile uintptr_t *raw = slot_data(h, 272);
    CHECK(user && other && user != other && raw == user && other == slot_data(h, 21));
    CHECK((void *)GetProcAddress(h, MAKEINTRESOURCEA(21)) == other);
    CHECK(FreeLibrary(h));

    uintptr_t saved = *user, untouched = *other;
    uintptr_t marker = saved ^ UINT64_C(0x13579bdf2468ace0);
    *raw = marker;
    volatile uintptr_t *again = (void *)GetProcAddress(second, MAKEINTRESOURCEA(272));
    BOOL bad = GetProcAddress(second, "#272") != NULL;
    uintptr_t observed = *user;
    *user = saved;
    CHECK(again == raw && !bad && observed == marker && *raw == saved && *other == untouched);
    CHECK(FreeLibrary(second));

    HMODULE pcap = LoadLibraryA("wpcap.dll");
    CHECK(is_port_builtin(pcap));
    const char *version = (void *)GetProcAddress(pcap, "pcap_version");
    version_fn get_version = (void *)GetProcAddress(pcap, "pcap_lib_version");
    const protocol *db = (void *)GetProcAddress(pcap, "eproto_db");
    CHECK(version && *version && get_version && get_version() == version);
    CHECK(db && db[0].name && !strcmp(db[0].name, "ip") && db[0].value == 0x0800);
    CHECK(db[1].name && !strcmp(db[1].name, "arp") && db[1].value == 0x0806);
    CHECK(!db[6].name && !db[6].value);
    CHECK(FreeLibrary(pcap));
    puts("PASS pe_data_lifetime");
    return 0;
}
