// WinINet's two actionable -noname slots from Wine 12.0-rc2.
// Verify PE ordinal resolution and the absence of public spellings.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL(WINAPI *disk_fn)(LPCSTR, DWORD *, DWORDLONG *, DWORDLONG *);
typedef BOOL(WINAPI *domain_fn)(LPCWSTR, LPCWSTR);

int main(void) {
    HMODULE inet = LoadLibraryA("wininet.dll");
    CHECK(inet);
    disk_fn disk = (void *)GetProcAddress(inet, MAKEINTRESOURCEA(102));
    domain_fn legal = (void *)GetProcAddress(inet, MAKEINTRESOURCEA(117));
    CHECK(disk && legal);
    const char *blocked[] = {
        "GetDiskInfoA",    "IsDomainLegalCookieDomainW",      "#102", "#117",
        "get_disk_info_a", "is_domain_legal_cookie_domain_w",
    };
    for (unsigned i = 0; i < sizeof(blocked) / sizeof(blocked[0]); ++i)
        CHECK(!GetProcAddress(inet, blocked[i]));

    const BYTE *base = (const BYTE *)inet;
    const IMAGE_DOS_HEADER *dos = (const void *)base;
    CHECK(dos->e_magic == IMAGE_DOS_SIGNATURE);
    const IMAGE_NT_HEADERS64 *pe = (const void *)(base + dos->e_lfanew);
    CHECK(pe->Signature == IMAGE_NT_SIGNATURE);
    DWORD rva = pe->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT].VirtualAddress;
    CHECK(rva);
    const IMAGE_EXPORT_DIRECTORY *dir = (const void *)(base + rva);
    CHECK(dir->Base <= 102 && 117 - dir->Base < dir->NumberOfFunctions);
    const DWORD *targets = (const void *)(base + dir->AddressOfFunctions);
    const WORD *slots = (const void *)(base + dir->AddressOfNameOrdinals);
    const DWORD *names = (const void *)(base + dir->AddressOfNames);
    CHECK((const void *)disk == base + targets[102 - dir->Base]);
    CHECK((const void *)legal == base + targets[117 - dir->Base]);
    for (DWORD n = 0; n < dir->NumberOfNames; ++n) {
        DWORD slot = slots[n] + dir->Base;
        CHECK(slot != 102 && slot != 117);
        for (unsigned i = 0; i < sizeof(blocked) / sizeof(blocked[0]); ++i)
            CHECK(strcmp((const char *)(base + names[n]), blocked[i]) != 0);
    }

    CHAR root[] = "C:\\";
    BYTE out[24];
    memset(out, 0x53, sizeof(out));
    CHECK(disk(root, (void *)(out + 1), (void *)(out + 6), (void *)(out + 15)));
    DWORD unit;
    DWORDLONG free_bytes, total;
    memcpy(&unit, out + 1, sizeof(unit));
    memcpy(&free_bytes, out + 6, sizeof(free_bytes));
    memcpy(&total, out + 15, sizeof(total));
    CHECK(unit == 1 && total && free_bytes <= total);
    CHECK(out[0] == 0x53 && out[5] == 0x53 && out[14] == 0x53 && out[23] == 0x53);
    ULARGE_INTEGER direct;
    CHECK(GetDiskFreeSpaceExA(root, NULL, &direct, NULL));
    CHECK(direct.QuadPart == total);
    CHECK(disk(root, NULL, NULL, NULL));
    CHECK(!disk(NULL, NULL, NULL, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    unit = 0x4567;
    CHECK(!disk("C:\\wininet-missing-dir\\nonexistent", &unit, NULL, NULL));
    CHECK(GetLastError() == ERROR_PATH_NOT_FOUND && unit == 0x4567);

    const WCHAR parent[] = L"Store.Invalid";
    BYTE wide[sizeof(parent) + 1];
    memcpy(wide + 1, parent, sizeof(parent));
    CHECK(legal((LPCWSTR)(wide + 1), L"host.sub.store.invalid"));
    CHECK(legal(L"store.invalid", L"store.invalid"));
    CHECK(!legal(L"store.invalid", L"otherstore.invalid"));
    CHECK(!legal(L"invalid", L"store.invalid"));
    CHECK(!legal(L"co.uk", L"store.co.uk"));
    CHECK(legal(L"store.co.uk", L"sub.store.co.uk"));
    CHECK(!legal(L".store.invalid", L"host.store.invalid") && GetLastError() == ERROR_INVALID_NAME);
    CHECK(!legal(NULL, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    puts("PASS wininet_ordinals");
    return 0;
}
