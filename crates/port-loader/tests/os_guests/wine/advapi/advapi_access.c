// Runtime guest-only identification handles. No impersonation, privilege
// adjustment, host authorization, or security descriptor writes to OS objects.
#undef _WIN32_WINNT
#include "check.h"
#include <sddl.h>
#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(adv, #name); \
    CHECK(p##name != NULL)
#define DECODE(text, name)            \
    PSECURITY_DESCRIPTOR name = NULL; \
    CHECK(pConvertStringSecurityDescriptorToSecurityDescriptorA(text, SDDL_REVISION_1, &name, NULL))
int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    BIND(ConvertStringSecurityDescriptorToSecurityDescriptorA);
    BIND(ConvertStringSidToSidA);
    BIND(OpenProcessToken);
    BIND(DuplicateToken);
    BIND(CheckTokenMembership);
    BIND(AccessCheck);
    BIND(AccessCheckByType);

    HANDLE primary = NULL, identified = NULL;
    CHECK(pOpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &primary));
    CHECK(pDuplicateToken(primary, SecurityIdentification, &identified));
    PSID world = NULL;
    CHECK(pConvertStringSidToSidA("S-1-1-0", &world));
    BOOL member = TRUE;
    CHECK(!pCheckTokenMembership(primary, world, &member) && !member);
    CHECK(GetLastError() == ERROR_NO_IMPERSONATION_TOKEN);
    CHECK(pCheckTokenMembership(identified, world, &member) && member);
    CHECK(pCheckTokenMembership(NULL, world, &member) && member);

    DECODE("O:SYG:BAD:(D;;GR;;;WD)(A;;GA;;;BU)", ordinary);
    GENERIC_MAPPING map = {1, 2, 4, 7};
    DWORD granted = 0xcab005e;
    BOOL status = 212;
    DWORD size = 0;
    CHECK(!pAccessCheck(ordinary, identified, 1, &map, NULL, &size, &granted, &status));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && size == sizeof(PRIVILEGE_SET));
    CHECK(granted == 0xcab005e && status == 212);
    PRIVILEGE_SET privileges;
    memset(&privileges, 0xcc, sizeof(privileges));
    CHECK(!pAccessCheck(ordinary, primary, 1, &map, &privileges, &size, &granted, &status));
    CHECK(GetLastError() == ERROR_NO_IMPERSONATION_TOKEN && status == 212);
    CHECK(!pAccessCheck(ordinary, identified, GENERIC_READ, &map, &privileges, &size, &granted, &status));
    CHECK(GetLastError() == ERROR_GENERIC_NOT_MAPPED && privileges.PrivilegeCount == 0xccccccccu);
    CHECK(pAccessCheck(ordinary, identified, 1, &map, &privileges, &size, &granted, &status));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED && !granted && !status);
    CHECK(pAccessCheck(ordinary, identified, MAXIMUM_ALLOWED, &map, &privileges, &size, &granted, &status));
    CHECK(granted == 6 && status && !privileges.PrivilegeCount);
    CHECK(pAccessCheck(ordinary, identified, ACCESS_SYSTEM_SECURITY, &map, &privileges, &size, &granted,
                       &status));
    CHECK(GetLastError() == ERROR_PRIVILEGE_NOT_HELD && !granted && !status);

    DECODE("O:SYG:BAD:(A;;GR;;;PS)(OA;;GW;00000000-0000-0000-0000-000000000001;;WD)", typed);
    GUID root = {0}, left = {0}, right = {0};
    left.Data4[7] = 1;
    right.Data4[7] = 2;
    OBJECT_TYPE_LIST hierarchy[] = {{0, 0, &root}, {1, 0, &left}, {1, 0, &right}};
    CHECK(pAccessCheckByType(typed, world, identified, 3, hierarchy, 2, &map, &privileges, &size, &granted,
                             &status));
    CHECK(status && granted == 3);
    CHECK(pAccessCheckByType(typed, world, identified, 3, hierarchy, 3, &map, &privileges, &size, &granted,
                             &status));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED && !status && !granted);
    hierarchy[1].Level = 2;
    CHECK(!pAccessCheckByType(typed, world, identified, 3, hierarchy, 3, &map, &privileges, &size, &granted,
                              &status));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(CloseHandle(identified) && CloseHandle(primary));
    CHECK(!LocalFree(ordinary) && !LocalFree(typed) && !LocalFree(world));
    puts("PASS advapi_access");
    return 0;
}
