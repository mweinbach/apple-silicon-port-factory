#undef _WIN32_WINNT
#include "check.h"
#include <lm.h>

typedef DWORD (WINAPI *use_add)(LPCWSTR, DWORD, const void *, DWORD *);
typedef DWORD (WINAPI *use_del)(LPCWSTR, LPCWSTR, DWORD);
typedef DWORD (WINAPI *use_enum)(LPCWSTR, DWORD, BYTE **, DWORD, DWORD *, DWORD *, DWORD *);
typedef DWORD (WINAPI *use_get)(LPCWSTR, LPCWSTR, DWORD, BYTE **);
typedef DWORD (WINAPI *free_buf)(void *);
typedef DWORD (WINAPI *query)(LPCWSTR, LPWSTR, DWORD *);
#define GET(module, type, var, symbol) type var = (type)(void *)GetProcAddress(module, #symbol); CHECK(var)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    HMODULE wk = LoadLibraryW(L"wkscli.dll");
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(net && wk && mpr);
    GET(wk, use_add, add, NetUseAdd);
    GET(net, use_del, remove_use, NetUseDel);
    GET(net, use_get, get, NetUseGetInfo);
    GET(wk, use_enum, list, NetUseEnum);
    GET(net, free_buf, release, NetApiBufferFree);
    GET(mpr, query, lookup, WNetGetConnectionW);

    USE_INFO_2 input;
    memset(&input, 0, sizeof(input));
    DWORD field = 0xdeadbeef;
    CHECK(add(NULL, 0, &input, &field) == ERROR_INVALID_LEVEL && field == 0xdeadbeef);
    CHECK(add(NULL, 2, &input, &field) == ERROR_INVALID_PARAMETER && field == 2);
    input.ui2_local = L"Q:";
    input.ui2_remote = L"\\\\guest\\shared";
    input.ui2_username = L"Fixture";
    input.ui2_domainname = L"WORKGROUP";
    input.ui2_asg_type = USE_DISKDEV;
    BYTE unaligned[sizeof(input) + 2];
    memset(unaligned, 0x5a, sizeof(unaligned));
    memcpy(unaligned + 1, &input, sizeof(input));
    CHECK(!add(NULL, 2, unaligned + 1, NULL));
    CHECK(unaligned[0] == 0x5a && unaligned[sizeof(unaligned) - 1] == 0x5a);

    WCHAR path[64];
    DWORD size = 64;
    CHECK(!lookup(input.ui2_local, path, &size));
    CHECK(!wcscmp(path, input.ui2_remote));
    BYTE *page = NULL;
    CHECK(!get(NULL, input.ui2_remote, 2, &page) && page);
    USE_INFO_2 *record = (USE_INFO_2 *)page;
    CHECK(!wcscmp(record->ui2_local, input.ui2_local));
    CHECK(!wcscmp(record->ui2_remote, input.ui2_remote));
    CHECK(!wcscmp(record->ui2_username, input.ui2_username));
    CHECK(!wcscmp(record->ui2_domainname, input.ui2_domainname));
    CHECK(record->ui2_usecount == 1 && !record->ui2_password && record->ui2_status == USE_OK);
    CHECK(!release(page));

    DWORD count = 7, total = 0, resume = 0;
    CHECK(list(NULL, 1, &page, 0, &count, &total, &resume) == ERROR_MORE_DATA);
    CHECK(!page && !count && total == 1 && !resume);
    CHECK(!list(NULL, 1, &page, MAX_PREFERRED_LENGTH, &count, &total, &resume));
    CHECK(page && count == 1 && total == 1 && !resume);
    CHECK(!wcscmp(((USE_INFO_1 *)page)->ui1_remote, input.ui2_remote));
    CHECK(!release(page));
    CHECK(remove_use(NULL, input.ui2_local, 3) == ERROR_INVALID_PARAMETER);
    CHECK(!remove_use(NULL, input.ui2_local, USE_NOFORCE));
    CHECK(get(NULL, input.ui2_remote, 1, &page) == NERR_UseNotFound && !page);
    puts("PASS network_netuse");
    return 0;
}
