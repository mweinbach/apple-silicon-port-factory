// Local NetAPI allocations and UTF-16 helpers. The effective OEM code page
// is the guest runtime's UTF-8 code page. No host or network lookups.
#undef _WIN32_WINNT
#include "check.h"
#include <lm.h>

typedef LPWSTR(WINAPI *from_oem)(LPCSTR);
typedef LPSTR(WINAPI *to_oem)(LPCWSTR);
typedef LPWSTR(WINAPI *duplicate_string)(LPCWSTR);
typedef DWORD(WINAPI *string_count)(LPCWSTR);
typedef BOOL(WINAPI *valid_unc)(LPCWSTR);

#define LOAD(module, type, name)                          \
    type p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)

int main(void) {
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE utils = LoadLibraryW(L"netutils.dll");
    CHECK(net && utils && GetOEMCP() == 65001);
    LOAD(net, from_oem, NetpAllocWStrFromStr);
    LOAD(net, to_oem, NetpAllocStrFromWStr);
    LOAD(net, duplicate_string, NetpAllocWStrFromWStr);
    LOAD(net, string_count, NetpTStrArrayEntryCount);
    LOAD(utils, valid_unc, NetpIsUncComputerNameValid);
    LOAD(net, __typeof__(&NetApiBufferSize), NetApiBufferSize);
    LOAD(net, __typeof__(&NetApiBufferFree), NetApiBufferFree);

    const WCHAR expected[] = {0xe9, 0x8a9e, 0xd83d, 0xde00, 0};
    const char oem[] = "\xc3\xa9\xe8\xaa\x9e\xf0\x9f\x98\x80";
    BYTE odd[2 + sizeof(expected)];
    memset(odd, 0x3f, sizeof(odd));
    memcpy(odd + 1, expected, sizeof(expected));
    DWORD bytes = 0;
    SetLastError(0x44cc);
    LPWSTR copy = pNetpAllocWStrFromWStr((LPCWSTR)(odd + 1));
    LPSTR narrow = pNetpAllocStrFromWStr((LPCWSTR)(odd + 1));
    CHECK(copy && narrow && GetLastError() == 0x44cc);
    CHECK(odd[0] == 0x3f && odd[sizeof(odd) - 1] == 0x3f);
    memset(odd + 1, 0, sizeof(expected));
    CHECK(!memcmp(copy, expected, sizeof(expected)));
    CHECK(!pNetApiBufferSize(narrow, &bytes) && bytes >= sizeof(oem));
    CHECK(!memcmp(narrow, oem, sizeof(oem)));
    LPWSTR back = pNetpAllocWStrFromStr(narrow);
    CHECK(back && !pNetApiBufferFree(narrow));
    CHECK(!memcmp(back, expected, sizeof(expected)));
    CHECK(!pNetApiBufferFree(copy) && !pNetApiBufferFree(back));
    CHECK(!pNetpAllocWStrFromStr(NULL) && !pNetpAllocStrFromWStr(NULL));
    CHECK(!pNetpAllocWStrFromWStr(NULL));

    const WCHAR entries[] = L"one\0two\0three\0\0ignore";
    CHECK(pNetpTStrArrayEntryCount(entries) == 3);
    CHECK(!pNetpTStrArrayEntryCount(L""));
    CHECK(pNetpIsUncComputerNameValid(L"\\\\host.invalid"));
    CHECK(!pNetpIsUncComputerNameValid(L"host"));
    CHECK(!pNetpIsUncComputerNameValid(L"\\\\host\\share"));
    CHECK(!pNetpIsUncComputerNameValid(L"\\\\*"));
    CHECK(FreeLibrary(utils));
    CHECK(FreeLibrary(net));
    puts("PASS netapi32_strings");
    return 0;
}
