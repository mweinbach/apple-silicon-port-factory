// Cases based on Wine 12.0-rc2 dlls/wintrust/tests/softpub.c and wintrust_main.c.
// Copyright 2001 Rein Klazes, 2007, 2010 Juan Lang, 2010 Andrey Turkin,
// 2016 Mark Jansen. LGPL-2.1-or-later. See LICENSE-LGPL-2.1.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <wincrypt.h>

typedef BOOL(WINAPI *known_usages_fn)(DWORD, PCCRYPT_OID_INFO **);

_Static_assert(offsetof(CRYPT_OID_INFO, dwGroupId) == 24, "Win64 OID group");
_Static_assert(offsetof(CRYPT_OID_INFO, ExtraInfo) == 32, "Win64 extra data");

int main(void) {
    HMODULE trust = LoadLibraryW(L"wintrust.dll");
    HMODULE crypt = LoadLibraryW(L"crypt32.dll");
    CHECK(trust && crypt);
    known_usages_fn get = (void *)GetProcAddress(trust, "WTHelperGetKnownUsages");
    __typeof__(&CryptFindOIDInfo) find_info = (void *)GetProcAddress(crypt, "CryptFindOIDInfo");
    CHECK(get && find_info);
    CHECK(!get(1, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!get(2, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);

    BYTE guarded[10];
    memset(guarded, 0x55, sizeof(guarded));
    PCCRYPT_OID_INFO **slot = (void *)(guarded + 1);
    CHECK(!get(0, slot) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(get(1, slot));
    PCCRYPT_OID_INFO *first, *second = NULL;
    memcpy(&first, guarded + 1, sizeof first);
    CHECK(first && get(1, &second) && second && first != second);
    DWORD n = 0, found = 0;
    while (n < 1024 && first[n]) {
        PCCRYPT_OID_INFO entry = first[n];
        CHECK(entry == second[n] && entry->cbSize == 64);
        CHECK(entry->dwGroupId == CRYPT_ENHKEY_USAGE_OID_GROUP_ID);
        CHECK(entry->pszOID && entry->pwszName && entry->pwszName[0]);
        CHECK(find_info(CRYPT_OID_INFO_OID_KEY, (void *)entry->pszOID, CRYPT_ENHKEY_USAGE_OID_GROUP_ID) ==
              entry);
        if (!strcmp(entry->pszOID, "1.3.6.1.5.5.7.3.3"))
            found++;
        ++n;
    }
    CHECK(n && n < 1024 && !second[n] && found == 1);
    CHECK(get(2, slot));
    memcpy(&first, guarded + 1, sizeof first);
    CHECK(!first && guarded[0] == 0x55 && guarded[9] == 0x55);
    CHECK(get(2, slot));
    CHECK(second[0]->dwGroupId == CRYPT_ENHKEY_USAGE_OID_GROUP_ID);
    CHECK(get(2, &second) && !second);
    CHECK(FreeLibrary(crypt));
    CHECK(FreeLibrary(trust));
    puts("wintrust_usages: OK");
    puts("PASS wintrust_usages");
    return 0;
}
