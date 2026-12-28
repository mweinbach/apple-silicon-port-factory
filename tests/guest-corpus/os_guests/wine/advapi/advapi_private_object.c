// Private descriptors reside entirely in caller-owned memory.
#undef _WIN32_WINNT
#include "check.h"
#include <sddl.h>
#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(adv, #name); \
    CHECK(p##name != NULL)
#define DECODE(s, name)               \
    PSECURITY_DESCRIPTOR name = NULL; \
    CHECK(pConvertStringSecurityDescriptorToSecurityDescriptorA(s, 1, &name, NULL))
int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv);
    BIND(ConvertStringSecurityDescriptorToSecurityDescriptorA);
    BIND(GetSecurityDescriptorDacl);
    BIND(GetSecurityDescriptorControl);
    BIND(GetAce);
    BIND(IsValidSecurityDescriptor);
    BIND(CreatePrivateObjectSecurity);
    BIND(CreatePrivateObjectSecurityEx);
    BIND(CreatePrivateObjectSecurityWithMultipleInheritance);
    BIND(ConvertToAutoInheritPrivateObjectSecurity);
    BIND(SetPrivateObjectSecurity);
    BIND(SetPrivateObjectSecurityEx);
    BIND(DestroyPrivateObjectSecurity);
    GENERIC_MAPPING map = {1, 2, 4, 7};
    PSECURITY_DESCRIPTOR child = NULL;
    BOOL present = FALSE, def = FALSE;
    PACL acl = NULL;
    CHECK(pCreatePrivateObjectSecurity(NULL, NULL, &child, FALSE, (HANDLE)(LONG_PTR)-4, &map));
    CHECK(child && pIsValidSecurityDescriptor(child));
    CHECK(pGetSecurityDescriptorDacl(child, &present, &acl, &def));
    CHECK(present && def && acl && !acl->AceCount);
    CHECK(pDestroyPrivateObjectSecurity(&child) && child == NULL);
    DECODE("O:SYG:BAD:(A;OI;GR;;;WD)", parent);
    DECODE("O:SYG:BAD:(D;;0x8;;;BU)", creator);
    DECODE("O:SYG:BAD:(A;;GW;;;BU)(D;ID;0x10;;;WD)", replacement);
    const DWORD flags = SEF_DACL_AUTO_INHERIT | SEF_AVOID_OWNER_CHECK | SEF_AVOID_PRIVILEGE_CHECK;
    CHECK(!pCreatePrivateObjectSecurity(NULL, creator, &child, FALSE, NULL, &map));
    CHECK(GetLastError() == ERROR_NO_TOKEN && !child);
    CHECK(pCreatePrivateObjectSecurityEx(parent, creator, &child, NULL, FALSE, flags, NULL, &map));
    CHECK(pGetSecurityDescriptorDacl(child, &present, &acl, &def));
    CHECK(present && !def && acl && acl->AceCount == 2);
    ACCESS_ALLOWED_ACE *ace = NULL;
    CHECK(pGetAce(acl, 0, (void **)&ace) && ace->Header.AceType == ACCESS_DENIED_ACE_TYPE && ace->Mask == 8);
    CHECK(pGetAce(acl, 1, (void **)&ace) && ace->Header.AceFlags == INHERITED_ACE && ace->Mask == 1);
    CHECK(pSetPrivateObjectSecurityEx(DACL_SECURITY_INFORMATION, replacement, &child, flags, &map, NULL));
    CHECK(pGetSecurityDescriptorDacl(child, &present, &acl, &def));
    CHECK(acl && acl->AceCount == 2);
    CHECK(pGetAce(acl, 0, (void **)&ace) && !ace->Header.AceFlags && ace->Mask == 2);
    CHECK(pGetAce(acl, 1, (void **)&ace) && ace->Header.AceFlags == INHERITED_ACE && ace->Mask == 1);
    CHECK(pSetPrivateObjectSecurity(DACL_SECURITY_INFORMATION, creator, &child, &map, NULL));
    CHECK(pGetSecurityDescriptorDacl(child, &present, &acl, &def) && acl && acl->AceCount == 1);
    CHECK(pDestroyPrivateObjectSecurity(&child));
    CHECK(!pDestroyPrivateObjectSecurity(&child) && GetLastError() == ERROR_INVALID_PARAMETER);
    DECODE("O:SYG:BAD:(A;;0x1;;;WD)", matching);
    CHECK(pConvertToAutoInheritPrivateObjectSecurity(parent, matching, &child, NULL, FALSE, &map));
    SECURITY_DESCRIPTOR_CONTROL control = 0;
    DWORD revision = 0;
    CHECK(pGetSecurityDescriptorControl(child, &control, &revision));
    CHECK(revision == 1 && (control & SE_DACL_AUTO_INHERITED) && !(control & SE_DACL_PROTECTED));
    CHECK(pGetSecurityDescriptorDacl(child, &present, &acl, &def) && acl && acl->AceCount == 1);
    CHECK(pGetAce(acl, 0, (void **)&ace) && ace->Header.AceFlags == INHERITED_ACE && ace->Mask == 1);
    CHECK(pDestroyPrivateObjectSecurity(&child));
    DECODE("O:SYG:BAD:(OA;OI;GR;;12345678-9abc-def0-1234-56789abcdef0;CG)", typed_parent);
    GUID other = {0}, type = {0x12345678, 0x9abc, 0xdef0, {0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0}};
    GUID *types[] = {&other, &type};
    CHECK(pCreatePrivateObjectSecurityWithMultipleInheritance(typed_parent, creator, &child, types, 2, FALSE,
                                                              flags, NULL, &map));
    CHECK(pGetSecurityDescriptorDacl(child, &present, &acl, &def) && acl && acl->AceCount == 2);
    CHECK(pGetAce(acl, 1, (void **)&ace));
    CHECK(ace->Header.AceType == ACCESS_ALLOWED_OBJECT_ACE_TYPE && ace->Mask == 1 &&
          ace->Header.AceFlags == INHERITED_ACE);
    CHECK(pDestroyPrivateObjectSecurity(&child));
    CHECK(!LocalFree(parent) && !LocalFree(creator) && !LocalFree(replacement) && !LocalFree(matching) &&
          !LocalFree(typed_parent));
    puts("PASS advapi_private_object");
    return 0;
}
