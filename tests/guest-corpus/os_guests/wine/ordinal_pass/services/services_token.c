#undef _WIN32_WINNT
#include "check.h"

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE a = LoadLibraryA("advapi32.dll");
    CHECK(a);
    __typeof__(&OpenProcessToken) open_token = (void *)GetProcAddress(a, "OpenProcessToken");
    __typeof__(&DuplicateTokenEx) duplicate = (void *)GetProcAddress(a, "DuplicateTokenEx");
    __typeof__(&CreateRestrictedToken) restrict_token = (void *)GetProcAddress(a, "CreateRestrictedToken");
    __typeof__(&IsTokenRestricted) is_restricted = (void *)GetProcAddress(a, "IsTokenRestricted");
    __typeof__(&CheckTokenMembership) membership = (void *)GetProcAddress(a, "CheckTokenMembership");
    __typeof__(&GetTokenInformation) query = (void *)GetProcAddress(a, "GetTokenInformation");
    __typeof__(&AdjustTokenPrivileges) adjust = (void *)GetProcAddress(a, "AdjustTokenPrivileges");
    __typeof__(&AdjustTokenGroups) groups = (void *)GetProcAddress(a, "AdjustTokenGroups");
    __typeof__(&SetTokenInformation) update = (void *)GetProcAddress(a, "SetTokenInformation");
    CHECK(open_token && duplicate && restrict_token && is_restricted && membership);
    CHECK(query && adjust && groups && update);
    HANDLE primary = NULL, copy = NULL, limited = NULL;
    CHECK(open_token(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &primary));
    CHECK(duplicate(primary, TOKEN_ALL_ACCESS, NULL, SecurityImpersonation, TokenImpersonation, &copy));
    const BYTE world[12] = {1,1,0,0,0,0,0,1,0,0,0,0};
    const BYTE users[16] = {1,2,0,0,0,0,0,5,32,0,0,0,33,2,0,0};
    SID_AND_ATTRIBUTES limit = {(void *)users, 0};
    CHECK(restrict_token(copy, 0, 0, NULL, 0, NULL, 1, &limit, &limited));
    CHECK(is_restricted(limited) && !is_restricted(copy));
    BOOL member = 0;
    CHECK(membership(copy, (void *)world, &member) && member);
    CHECK(membership(limited, (void *)world, &member) && !member);
    CHECK(membership(limited, (void *)users, &member) && member);
    TOKEN_GROUPS mandatory = {1,{{(void *)world,0}}};
    CHECK(!groups(copy, FALSE, &mandatory, 0, NULL, NULL) && GetLastError() == ERROR_CANT_DISABLE_MANDATORY);
    TOKEN_PRIMARY_GROUP group = {(void *)world};
    CHECK(update(copy, TokenPrimaryGroup, &group, sizeof(group)));
    BYTE data[65];
    DWORD bytes = 0;
    CHECK(query(copy, TokenPrimaryGroup, data + 1, 64, &bytes) && bytes == 20);
    CHECK(!memcmp(data + 9, world, sizeof(world)));
    memset(data, 0xa5, sizeof(data));
    TOKEN_PRIVILEGES prior;
    CHECK(!adjust(copy, TRUE, NULL, 15, (void *)(data + 1), &bytes) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(bytes == sizeof(prior) && data[1] == 0xa5);
    CHECK(adjust(copy, TRUE, NULL, sizeof(prior), (void *)(data + 1), &bytes));
    memcpy(&prior, data + 1, sizeof(prior));
    CHECK(prior.PrivilegeCount == 1 && prior.Privileges[0].Luid.LowPart == 23);
    CHECK(data[0] == 0xa5 && data[17] == 0xa5);
    CHECK(query(copy, TokenPrivileges, data + 1, 64, &bytes) && bytes == 16);
    CHECK(!(data[13] & SE_PRIVILEGE_ENABLED));
    CHECK(query(primary, TokenPrivileges, data + 1, 64, &bytes) && (data[13] & SE_PRIVILEGE_ENABLED));
    CHECK(CloseHandle(limited) && CloseHandle(copy) && CloseHandle(primary));
    puts("PASS services_token");
    return 0;
}
