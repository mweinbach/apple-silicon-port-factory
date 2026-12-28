// Read-only WinTrust catalog-admin ABI and PE hash check.
// Behavior based on Wine 12.0-rc2 dlls/wintrust/{crypt.c,tests/crypt.c}
// and include/mscat.h. Copyright 2000-2002 Stuart Caie, 2002 Patrik
// Stridvall, 2003 Greg Turner, 2004 Francois Gouget, 2006 James Hawkins,
// 2007 Paul Vriens, 2008 Juan Lang, 2008 Hans Leidekker for CodeWeavers.
// LGPL-2.1-or-later. See LICENSE-LGPL-2.1.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <wincrypt.h>
#include <mscat.h>
#include <bcrypt.h>

_Static_assert(sizeof(HCATADMIN) == 8 && sizeof(HCATINFO) == 8, "catalog handles");
_Static_assert(sizeof(CATALOG_INFO) == 524 && offsetof(CATALOG_INFO, wszCatalogFile) == 4, "path buffer");

#define BIND(module, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)

int main(void) {
    HMODULE legacy = LoadLibraryW(L"mscat32.dll");
    HMODULE trust = LoadLibraryW(L"wintrust.dll");
    HMODULE bcrypt = LoadLibraryW(L"bcrypt.dll");
    CHECK(legacy && trust && bcrypt);
    BIND(legacy, CryptCATAdminAcquireContext);
    BIND(trust, CryptCATAdminAcquireContext2);
    BIND(trust, CryptCATAdminReleaseContext);
    BIND(legacy, CryptCATAdminCalcHashFromFileHandle);
    BIND(trust, CryptCATAdminCalcHashFromFileHandle2);
    BIND(trust, CryptCATAdminResolveCatalogPath);
    BIND(legacy, CryptCATAdminEnumCatalogFromHash);
    BIND(legacy, CryptCATAdminReleaseCatalogContext);
    BIND(legacy, CryptCATCatalogInfoFromContext);
    BIND(bcrypt, BCryptOpenAlgorithmProvider);
    BIND(bcrypt, BCryptCloseAlgorithmProvider);
    BIND(bcrypt, BCryptHash);

    HCATADMIN a = NULL, b = NULL;
    CHECK(!pCryptCATAdminAcquireContext(&a, NULL, 1));
    CHECK(!a && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pCryptCATAdminAcquireContext2(&a, NULL, L"no-such-alg", NULL, 0));
    CHECK(!a && GetLastError() == (DWORD)NTE_BAD_ALGID);
    CHECK(pCryptCATAdminAcquireContext(&a, NULL, 0) && a);
    CHECK(pCryptCATAdminAcquireContext2(&b, NULL, L"SHA256", NULL, 0) && b && a != b);

    CATALOG_INFO info = {0};
    info.cbStruct = sizeof info;
    WCHAR input[] = L"read-only.cat";
    CHECK(pCryptCATAdminResolveCatalogPath(a, input, &info, 0));
    CHECK(!wcscmp(info.wszCatalogFile,
                  L"C:\\Windows\\system32\\catroot\\{127d0a1d-4ef2-11d1-8608-00c04fc295ee}\\read-only.cat"));
    CHECK(!pCryptCATCatalogInfoFromContext(a, &info, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pCryptCATAdminReleaseCatalogContext(a, b, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pCryptCATAdminEnumCatalogFromHash(a, NULL, 20, 0, NULL) &&
          GetLastError() == ERROR_INVALID_PARAMETER);

    // Use only our own generated guest image on the C: drive.
    WCHAR self[MAX_PATH];
    DWORD n = GetModuleFileNameW(NULL, self, MAX_PATH);
    CHECK(n > 3 && n < MAX_PATH && (self[0] == 'C' || self[0] == 'c') && self[1] == ':' && self[2] == '\\');
    HANDLE f = CreateFileW(self, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD bytes = GetFileSize(f, NULL), got = 0;
    CHECK(bytes >= sizeof(IMAGE_NT_HEADERS64) && bytes < (16U << 20));
    BYTE *memory = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, bytes + 8);
    CHECK(memory && ReadFile(f, memory, bytes, &got, NULL) && got == bytes);
    IMAGE_DOS_HEADER dos;
    memcpy(&dos, memory, sizeof dos);
    CHECK(dos.e_magic == IMAGE_DOS_SIGNATURE && dos.e_lfanew >= 64 &&
          (DWORD)dos.e_lfanew <= bytes - sizeof(IMAGE_NT_HEADERS64));
    IMAGE_NT_HEADERS64 image;
    memcpy(&image, memory + dos.e_lfanew, sizeof image);
    CHECK(image.Signature == IMAGE_NT_SIGNATURE &&
          image.OptionalHeader.Magic == IMAGE_NT_OPTIONAL_HDR64_MAGIC);
    CHECK(!image.OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_SECURITY].VirtualAddress);
    CHECK(!image.OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_SECURITY].Size);

    DWORD checksum = dos.e_lfanew + offsetof(IMAGE_NT_HEADERS64, OptionalHeader.CheckSum);
    DWORD security = dos.e_lfanew + offsetof(IMAGE_NT_HEADERS64,
                                             OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_SECURITY]);
    DWORD padded = (bytes + 7) & ~7U;
    memmove(memory + checksum, memory + checksum + 4, security - checksum - 4);
    memmove(memory + security - 4, memory + security + 8, padded - security - 8);
    CHECK(SetFilePointer(f, 17, NULL, FILE_BEGIN) == 17);

    for (int i = 0; i < 2; i++) {
        BCRYPT_ALG_HANDLE algorithm = NULL;
        DWORD length = i ? 32 : 20;
        BYTE expected[32], guard[34], size[6];
        memset(guard, 0x55, sizeof guard);
        memset(size, 0, sizeof size);
        CHECK(!pBCryptOpenAlgorithmProvider(&algorithm, i ? L"SHA256" : L"SHA1", NULL, 0));
        CHECK(!pBCryptHash(algorithm, NULL, 0, memory, padded - 12, expected, length));
        CHECK(!pBCryptCloseAlgorithmProvider(algorithm, 0));
        DWORD *odd = (void *)(size + 1);
        CHECK(pCryptCATAdminCalcHashFromFileHandle2(i ? b : a, f, odd, NULL, 0));
        CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && size[1] == length);
        CHECK(size[0] == 0 && size[5] == 0);
        CHECK(SetFilePointer(f, 0, NULL, FILE_CURRENT) == 17);
        if (i)
            CHECK(pCryptCATAdminCalcHashFromFileHandle2(b, f, odd, guard + 1, 0));
        else
            CHECK(pCryptCATAdminCalcHashFromFileHandle(f, odd, guard + 1, 0));
        CHECK(GetLastError() == 0 && !memcmp(guard + 1, expected, length));
        CHECK(guard[0] == 0x55 && guard[length + 1] == 0x55 && size[1] == length);
        CHECK(SetFilePointer(f, 0, NULL, FILE_CURRENT) == 17);
    }
    CHECK(HeapFree(GetProcessHeap(), 0, memory));
    CHECK(CloseHandle(f));
    CHECK(pCryptCATAdminReleaseContext(a, 0));
    CHECK(!pCryptCATAdminReleaseContext(a, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pCryptCATAdminReleaseContext(b, 0));
    CHECK(FreeLibrary(bcrypt));
    CHECK(FreeLibrary(trust));
    CHECK(FreeLibrary(legacy));
    puts("wintrust_admin: OK");
    puts("PASS wintrust_admin");
    return 0;
}
