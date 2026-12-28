// Offline NetAPI guest. The private path signatures are Win64 equivalents
// of the local and server forms of [MS-SRVS] 3.1.4.29-34.
#undef _WIN32_WINNT
#include "check.h"
#include <lm.h>
#include <davclnt.h>

typedef DWORD(WINAPI *path_type)(LPCWSTR, DWORD *, DWORD);
typedef DWORD(WINAPI *path_canonicalize)(LPCWSTR, LPWSTR, DWORD, LPCWSTR, DWORD *, DWORD);
typedef LONG(WINAPI *path_compare)(LPCWSTR, LPCWSTR, DWORD, DWORD);
typedef DWORD(WINAPI *remote_path_type)(LPCWSTR, LPCWSTR, DWORD *, DWORD);
typedef DWORD(WINAPI *remote_path_canonicalize)(LPCWSTR, LPCWSTR, LPWSTR, DWORD, LPCWSTR, DWORD *, DWORD);
typedef LONG(WINAPI *remote_path_compare)(LPCWSTR, LPCWSTR, LPCWSTR, DWORD, DWORD);
typedef DWORD(WINAPI *name_validate)(LPCWSTR, DWORD, DWORD);
typedef DWORD(WINAPI *remote_name_validate)(LPCWSTR, LPCWSTR, DWORD, DWORD);

#define LOAD(module, type, name)                          \
    type p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)

int main(void) {
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE utils = LoadLibraryW(L"netutils.dll");
    HMODULE srv = LoadLibraryW(L"srvcli.dll");
    CHECK(net && utils && srv);
    LOAD(utils, path_type, NetpwPathType);
    LOAD(utils, path_canonicalize, NetpwPathCanonicalize);
    LOAD(utils, path_compare, NetpwPathCompare);
    LOAD(net, remote_path_type, I_NetPathType);
    LOAD(net, remote_path_canonicalize, I_NetPathCanonicalize);
    LOAD(net, remote_path_compare, I_NetPathCompare);
    LOAD(utils, name_validate, NetpwNameValidate);
    LOAD(utils, path_compare, NetpwNameCompare);
    LOAD(net, remote_name_validate, I_NetNameValidate);
    LOAD(net, remote_path_compare, I_NetNameCompare);
    LOAD(net, __typeof__(&DavGetUNCFromHTTPPath), DavGetUNCFromHTTPPath);
    LOAD(net, __typeof__(&DavGetHTTPFromUNCPath), DavGetHTTPFromUNCPath);
    LOAD(net, __typeof__(&NetApiBufferFree), NetApiBufferFree);
    LOAD(net, __typeof__(&NetUserGetInfo), NetUserGetInfo);
    LOAD(srv, __typeof__(&NetShareCheck), NetShareCheck);

    DWORD kind = 0;
    CHECK(!pNetpwPathType(L"folder\\*.txt", &kind, 0) && kind == 8193);
    CHECK(!pI_NetPathType(NULL, L"\\\\example\\share", &kind, 0) && kind == 4096);
    CHECK(pI_NetPathType(NULL, L"x|y", &kind, 0) == ERROR_INVALID_NAME);
    CHECK(kind == 4096);
    WCHAR canonical[48];
    const WCHAR expected[] = L"c:\\Root\\File.TXT";
    BYTE narrow[6], output[2 + sizeof(expected)];
    memset(narrow, 0xcb, sizeof(narrow));
    memset(output, 0xad, sizeof(output));
    memset(narrow + 1, 0, sizeof(DWORD));
    DWORD *type = (DWORD *)(narrow + 1);
    WCHAR *dest = (WCHAR *)(output + 1);
    CHECK(pI_NetPathCanonicalize(NULL, L"one/../File.TXT", dest, sizeof(expected) - 1, L"c:\\Root", type,
                                 0) == NERR_BufTooSmall);
    CHECK(output[1] == 0xad && output[sizeof(expected)] == 0xad);
    CHECK(!pI_NetPathCanonicalize(NULL, L"one/../File.TXT", dest, sizeof(expected), L"c:\\Root", type, 0));
    memcpy(&kind, narrow + 1, sizeof(kind));
    CHECK(kind == 8198 && narrow[0] == 0xcb && narrow[5] == 0xcb);
    CHECK(output[0] == 0xad && output[sizeof(output) - 1] == 0xad);
    CHECK(!memcmp(output + 1, expected, sizeof(expected)));
    CHECK(!pNetpwPathCompare(L"a/b/../x", L"a\\x", 0, 0));
    CHECK(pI_NetPathCompare(NULL, L"a", L"b", 8192, 1) == -1);
    kind = 0;
    CHECK(!pNetpwPathCanonicalize(L"com4:", canonical, sizeof(canonical), NULL, &kind, 0));
    CHECK(kind == 16416 && !wcscmp(canonical, L"COM4"));
    CHECK(!pNetpwNameValidate(L"WORKGROUP", 13, 0));
    CHECK(pI_NetNameValidate(NULL, L"bad|name", 4, 0) == ERROR_INVALID_NAME);
    CHECK(!pNetpwNameCompare(L"users", L"Users", 3, 0));
    CHECK(pI_NetNameCompare(NULL, L"a", L"b", 3, 0) == -1);

    DWORD length = 48;
    CHECK(!pDavGetUNCFromHTTPPath(L"https://host:443/a//", canonical, &length));
    CHECK(!wcscmp(canonical, L"\\\\host@SSL\\DavWWWRoot\\a") && length == wcslen(canonical) + 1);
    length = 48;
    CHECK(pDavGetHTTPFromUNCPath(L"\\\\host@80@SSL\\a", canonical, &length) == ERROR_INVALID_PARAMETER);
    CHECK(length == 48);
    CHECK(!pNetShareCheck(NULL, L"C:", &kind) && kind == STYPE_SPECIAL);

    BYTE *row = NULL;
    CHECK(!pNetUserGetInfo(NULL, L"Guest", 24, &row));
    USER_INFO_24 *user = (USER_INFO_24 *)row;
    CHECK(user && !user->usri24_internet_identity && user->usri24_user_sid);
    DWORD rid;
    memcpy(&rid, (BYTE *)user->usri24_user_sid + 24, sizeof(rid));
    CHECK(rid == DOMAIN_USER_RID_GUEST);
    CHECK(!pNetApiBufferFree(row));
    CHECK(FreeLibrary(srv));
    CHECK(FreeLibrary(utils));
    CHECK(FreeLibrary(net));
    puts("PASS netapi32_paths");
    return 0;
}
