// The access changes in this probe are limited to an in-process guest
// token copy and the guest test thread. Never run against host providers.
#undef _WIN32_WINNT
#include "check.h"

#define NT_CALL(name, ...) LONG (WINAPI *p##name)(__VA_ARGS__) = \
    (void *)GetProcAddress(nt, #name); CHECK(p##name)
#define NT_CODE(x) ((LONG)(x##u))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll"), adv = LoadLibraryW(L"advapi32.dll");
    CHECK(nt && adv && is_port_builtin(adv));
    NT_CALL(NtOpenProcessToken, HANDLE, DWORD, PHANDLE);
    NT_CALL(NtOpenProcessTokenEx, HANDLE, DWORD, DWORD, PHANDLE);
    NT_CALL(NtOpenThreadToken, HANDLE, DWORD, BYTE, PHANDLE);
    NT_CALL(NtOpenThreadTokenEx, HANDLE, DWORD, BYTE, DWORD, PHANDLE);
    NT_CALL(NtDuplicateToken, HANDLE, DWORD, const void *, BYTE, DWORD, PHANDLE);
    NT_CALL(NtCompareTokens, HANDLE, HANDLE, BYTE *);
    NT_CALL(NtQueryInformationToken, HANDLE, DWORD, void *, DWORD, DWORD *);
    NT_CALL(NtSetInformationToken, HANDLE, DWORD, const void *, DWORD);
    NT_CALL(NtAdjustPrivilegesToken, HANDLE, BYTE, const void *, DWORD, void *, DWORD *);
    NT_CALL(NtAdjustGroupsToken, HANDLE, BYTE, const void *, DWORD, void *, DWORD *);
    NT_CALL(NtFilterToken, HANDLE, DWORD, const void *, const void *, const void *, PHANDLE);
    NT_CALL(NtImpersonateAnonymousToken, HANDLE);
    NT_CALL(RtlAdjustPrivilege, DWORD, BYTE, BYTE, BYTE *);
    NT_CALL(RtlImpersonateSelf, DWORD);
    NT_CALL(NtClose, HANDLE);
    BOOL (WINAPI *revert)(void) = (void *)GetProcAddress(adv, "RevertToSelf");
    CHECK(revert);
    const HANDLE process = (HANDLE)(LONG_PTR)-1, thread = (HANDLE)(LONG_PTR)-2;
    const DWORD access = TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_GROUPS |
                         TOKEN_ADJUST_PRIVILEGES | TOKEN_ADJUST_DEFAULT;
    BYTE guard[10], area[66], flag[3] = {0xcd, 0xcd, 0xcd};
    DWORD length = 0;
    HANDLE original = NULL, copy = NULL, limited = NULL, result = NULL;
    memset(guard, 0xab, sizeof(guard));
    SetLastError(0x5678);
    CHECK(pNtOpenProcessTokenEx(process, access, 2, (PHANDLE)(void *)(guard+1)) == 0);
    memcpy(&original, guard+1, sizeof(original));
    CHECK(original && guard[0] == 0xab && guard[9] == 0xab);
    CHECK(pNtQueryInformationToken(original, TokenUser, NULL, 0, &length) == NT_CODE(0xc0000023));
    CHECK(length >= sizeof(TOKEN_USER) + 12 && length <= sizeof(area)-2);
    memset(area, 0xce, sizeof(area));
    CHECK(pNtQueryInformationToken(original, TokenUser, area+1, length-1, &length) == NT_CODE(0xc0000023));
    CHECK(area[1] == 0xce && area[length] == 0xce);
    CHECK(pNtQueryInformationToken(original, TokenUser, area+1, length, &length) == 0);
    TOKEN_USER user;
    memcpy(&user, area+1, sizeof(user));
    CHECK(user.User.Sid == area+1+sizeof(user) && area[0] == 0xce && area[length+1] == 0xce);
    CHECK(pNtQueryInformationToken(original, TokenSource, area, sizeof(area), &length) == NT_CODE(0xc0000022));
    CHECK(pNtOpenProcessToken(process, TOKEN_QUERY, &limited) == 0);
    CHECK(pNtDuplicateToken(limited, 0, NULL, 0, TokenPrimary, &result) == NT_CODE(0xc0000022));
    CHECK(!result && pNtClose(limited) == 0);
    CHECK(pNtDuplicateToken(original, 0, NULL, 0, TokenPrimary, &copy) == 0);
    CHECK(pNtCompareTokens(copy, original, flag+1) == 0 && flag[1] == 1);
    CHECK(flag[0] == 0xcd && flag[2] == 0xcd);

    // Only the private copy is modified. A short previous-state buffer
    // reports the entire length without committing the change.
    TOKEN_PRIVILEGES change = {1, {{{23,0},0}}};
    memset(area, 0xac, sizeof(area));
    CHECK(pNtAdjustPrivilegesToken(copy, 0, &change, 15, area+1, &length) == NT_CODE(0xc0000023));
    CHECK(length == 16 && area[1] == 0xac);
    CHECK(pNtCompareTokens(copy, original, flag+1) == 0 && flag[1] == 1);
    CHECK(pNtAdjustPrivilegesToken(copy, 0, &change, 16, area+1, &length) == 0);
    CHECK(length == 16 && area[0] == 0xac && area[17] == 0xac);
    CHECK(pNtCompareTokens(copy, original, flag+1) == 0 && !flag[1]);
    CHECK(pNtDuplicateToken(copy, 0, NULL, 1, TokenPrimary, &limited) == 0);
    DWORD n = 0xff;
    CHECK(pNtQueryInformationToken(limited, TokenPrivileges, &n, 4, &length) == 0 && !n);
    CHECK(pNtClose(limited) == 0);
    CHECK(pNtAdjustPrivilegesToken(copy, 0, area+1, 0, NULL, NULL) == 0);
    CHECK(pNtCompareTokens(copy, original, flag+1) == 0 && flag[1] == 1);
    change.Privileges[0].Luid.LowPart = 0xffff;
    CHECK(pNtAdjustPrivilegesToken(copy, 0, &change, 0, NULL, NULL) == 0x106);
    TOKEN_DEFAULT_DACL none = { NULL };
    CHECK(pNtSetInformationToken(copy, TokenDefaultDacl, &none, sizeof(none)-1) == NT_CODE(0xc0000004));
    CHECK(pNtSetInformationToken(copy, TokenDefaultDacl, &none, sizeof(none)) == 0);

    BYTE world[12] = {1,1,0,0,0,0,0,1};
    TOKEN_GROUPS group = {1, {{world,0}}};
    CHECK(pNtAdjustGroupsToken(copy, 0, &group, 0, NULL, NULL) == NT_CODE(0xc000005d));
    CHECK(pNtFilterToken(copy, 0, &group, NULL, &group, &limited) == 0);
    CHECK(pNtQueryInformationToken(limited, TokenIsRestricted, &n, 4, &length) == 0 && n == 1);
    group.Groups[0].Attributes = SE_GROUP_ENABLED;
    CHECK(pNtAdjustGroupsToken(limited, 0, &group, 0, NULL, NULL) == NT_CODE(0xc00002b3));
    CHECK(pNtClose(limited) == 0 && pNtClose(copy) == 0 && pNtClose(original) == 0);
    CHECK(GetLastError() == 0x5678);

    CHECK(pNtOpenThreadToken(thread, TOKEN_QUERY, 0, &result) == NT_CODE(0xc000007c));
    CHECK(pRtlImpersonateSelf(SecurityIdentification) == 0);
    CHECK(pNtOpenThreadToken(thread, TOKEN_QUERY, 0, &result) == NT_CODE(0xc00000a5));
    CHECK(pNtOpenThreadTokenEx(thread, TOKEN_QUERY, 1, 2, &result) == 0);
    CHECK(pNtQueryInformationToken(result, TokenImpersonationLevel, &n, 4, &length) == 0);
    CHECK(n == SecurityIdentification && pNtClose(result) == 0);
    CHECK(pRtlImpersonateSelf(SecurityImpersonation) == 0);
    CHECK(pRtlAdjustPrivilege(23, 0, 1, flag+1) == 0 && flag[1] == 1);
    CHECK(pRtlAdjustPrivilege(23, 1, 1, flag+1) == 0 && flag[1] == 0);
    CHECK(pRtlAdjustPrivilege(0xffff, 1, 1, flag+1) == NT_CODE(0xc0000061));
    CHECK(flag[0] == 0xcd && flag[1] == 0 && flag[2] == 0xcd);
    CHECK(pNtImpersonateAnonymousToken(thread) == 0);
    CHECK(pNtOpenThreadToken(thread, TOKEN_QUERY, 1, &result) == NT_CODE(0xc00000a6));
    CHECK(!result && revert());
    CHECK(pNtOpenThreadToken(thread, TOKEN_QUERY, 1, &result) == NT_CODE(0xc000007c));
    puts("PASS vulkan_nt_token_access");
    return 0;
}
