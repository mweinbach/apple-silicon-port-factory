// Verify the local well-known account path across UTF-16 and ANSI calls.
#undef _WIN32_WINNT
#include "check.h"
#include <wchar.h>

typedef BOOL(WINAPI *sidlocal_fn)(PSID, LPSTR, LPDWORD, LPSTR, LPDWORD, PSID_NAME_USE);
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    __typeof__(&LookupAccountNameW) lookup = (void *)GetProcAddress(adv, "LookupAccountNameW");
    sidlocal_fn reverse = (void *)GetProcAddress(adv, "LookupAccountSidLocalA");
    CHECK(lookup && reverse);
    BYTE sid[18];
    memset(sid, 0x61, sizeof(sid));
    DWORD bytes = 0, chars = 0;
    SID_NAME_USE use = SidTypeUnknown;
    CHECK(!lookup(NULL, L"BUILTIN\\Users", NULL, &bytes, NULL, &chars, &use));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && bytes == 16 && chars == 8);
    WCHAR domain[8] = {0};
    CHECK(lookup(NULL, L"bUiLtiN\\uSErs", sid + 1, &bytes, domain, &chars, &use));
    CHECK(bytes == 16 && chars == 7 && use == SidTypeAlias && !wcscmp(domain, L"BUILTIN"));
    CHECK(sid[0] == 0x61 && sid[17] == 0x61);
    const BYTE users[] = {1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0};
    CHECK(!memcmp(sid + 1, users, sizeof(users)));
    DWORD count = 0;
    chars = 0;
    CHECK(!reverse(sid + 1, NULL, &count, NULL, &chars, &use));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && count == 6 && chars == 8);
    char account[7] = {0}, prefix[9] = {0};
    account[6] = prefix[8] = 'K';
    CHECK(reverse(sid + 1, account, &count, prefix, &chars, &use));
    CHECK(count == 5 && chars == 7 && use == SidTypeAlias);
    CHECK(!strcmp(account, "Users") && !strcmp(prefix, "BUILTIN"));
    CHECK(account[6] == 'K' && prefix[8] == 'K');
    CHECK(!lookup(NULL, L"NT AUTHORITY\\Users", sid + 1, &bytes, domain, &chars, &use));
    CHECK(GetLastError() == ERROR_NONE_MAPPED);
    const char *imports[] = {
        "SystemFunction001", "SystemFunction002", "SystemFunction004", "SystemFunction005",
        "SystemFunction010", "SystemFunction011", "SystemFunction014", "SystemFunction015",
        "SystemFunction016", "SystemFunction018", "SystemFunction020", "SystemFunction021",
        "SystemFunction022", "SystemFunction023", "SystemFunction024", "SystemFunction025",
        "SystemFunction026", "SystemFunction027", "SystemFunction032"};
    for (unsigned i = 0; i < sizeof(imports) / sizeof(imports[0]); ++i)
        CHECK(GetProcAddress(adv, imports[i]));
    puts("PASS advapi_lookup_mixed");
    return 0;
}
