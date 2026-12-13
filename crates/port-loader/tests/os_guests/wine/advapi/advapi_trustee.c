/* Win64 caller-owned data only. No security descriptor is applied to an object. */
#undef _WIN32_WINNT
#include "check.h"
#include <aclapi.h>
#include <stddef.h>

_Static_assert(sizeof(TRUSTEE_A) == 32 && offsetof(TRUSTEE_W, ptstrName) == 24, "Win64 trustee layout");
_Static_assert(sizeof(EXPLICIT_ACCESS_W) == 48 && offsetof(EXPLICIT_ACCESS_A, Trustee) == 16,
               "Win64 access layout");
_Static_assert(sizeof(OBJECTS_AND_SID) == 48 && offsetof(OBJECTS_AND_SID, pSid) == 40,
               "Win64 objects layout");

#define LOAD(f)                                                                  \
    __typeof__(&f) p##f = (__typeof__(&f))(uintptr_t)GetProcAddress(module, #f); \
    CHECK(p##f != NULL)

int main(void) {
    HMODULE module = LoadLibraryW(L"advapi32.dll");
    CHECK(module != NULL);
    LOAD(BuildTrusteeWithNameA);
    LOAD(BuildTrusteeWithNameW);
    LOAD(BuildTrusteeWithSidA);
    LOAD(BuildTrusteeWithSidW);
    LOAD(BuildTrusteeWithObjectsAndNameA);
    LOAD(BuildTrusteeWithObjectsAndNameW);
    LOAD(BuildTrusteeWithObjectsAndSidA);
    LOAD(BuildTrusteeWithObjectsAndSidW);
    LOAD(GetTrusteeFormA);
    LOAD(GetTrusteeFormW);
    LOAD(GetTrusteeNameA);
    LOAD(GetTrusteeNameW);
    LOAD(GetTrusteeTypeA);
    LOAD(GetTrusteeTypeW);
    LOAD(BuildExplicitAccessWithNameA);
    LOAD(BuildSecurityDescriptorA);
    LOAD(GetExplicitEntriesFromAclA);
    LOAD(GetExplicitEntriesFromAclW);
    LOAD(LookupSecurityDescriptorPartsA);
    LOAD(LookupSecurityDescriptorPartsW);

    BYTE raw[34] __attribute__((aligned(8)));
    memset(raw, 0xcc, sizeof(raw));
    PTRUSTEE_A odd = (PTRUSTEE_A)(void *)(raw + 1);
    char everyone[] = "Everyone", system[] = "SYSTEM", object[] = "object";
    WCHAR namew[] = L"Everyone", inherited[] = L"inherited";
    BYTE local_system[] = {1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0};
    BYTE world[] = {1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0};
    GUID id = {0x87654321, 0x6543, 0x1234, {10, 20, 30, 40, 50, 60, 70, 80}}, zero = {0};
    OBJECTS_AND_NAME_A ona;
    OBJECTS_AND_NAME_W onw;
    OBJECTS_AND_SID osid;
    TRUSTEE_A group;
    TRUSTEE_W wide;
    pBuildTrusteeWithNameA(odd, everyone);
    CHECK(pGetTrusteeFormA(odd) == TRUSTEE_IS_NAME && pGetTrusteeNameA(odd) == everyone);
    CHECK(pGetTrusteeTypeA(odd) == TRUSTEE_IS_UNKNOWN);
    CHECK(raw[0] == 0xcc && raw[33] == 0xcc);
    pBuildTrusteeWithNameW(&wide, namew);
    CHECK(pGetTrusteeFormW(&wide) == TRUSTEE_IS_NAME && pGetTrusteeNameW(&wide) == namew);
    CHECK(pGetTrusteeTypeW(&wide) == TRUSTEE_IS_UNKNOWN);
    pBuildTrusteeWithSidW(&wide, world);
    CHECK(pGetTrusteeFormW(&wide) == TRUSTEE_IS_SID && (void *)pGetTrusteeNameW(&wide) == world);
    pBuildTrusteeWithObjectsAndNameA(&group, &ona, SE_KERNEL_OBJECT, object, NULL, everyone);
    CHECK(pGetTrusteeFormA(&group) == TRUSTEE_IS_OBJECTS_AND_NAME);
    CHECK((void *)pGetTrusteeNameA(&group) == &ona && ona.ptstrName == everyone);
    CHECK(ona.ObjectsPresent == ACE_OBJECT_TYPE_PRESENT && ona.ObjectTypeName == object);
    pBuildTrusteeWithObjectsAndNameW(&wide, &onw, SE_KERNEL_OBJECT, NULL, inherited, namew);
    CHECK(onw.ObjectsPresent == ACE_INHERITED_OBJECT_TYPE_PRESENT &&
          onw.InheritedObjectTypeName == inherited);
    CHECK(onw.ptstrName == namew && !onw.ObjectTypeName);
    pBuildTrusteeWithObjectsAndSidA(&group, &osid, &id, NULL, world);
    CHECK(pGetTrusteeFormA(&group) == TRUSTEE_IS_OBJECTS_AND_SID);
    CHECK(osid.ObjectsPresent == 1 && !memcmp(&osid.ObjectTypeGuid, &id, sizeof(GUID)));
    CHECK(!memcmp(&osid.InheritedObjectTypeGuid, &zero, sizeof(GUID)) && (void *)osid.pSid == world);
    pBuildTrusteeWithObjectsAndSidW(&wide, &osid, NULL, &id, local_system);
    CHECK(osid.ObjectsPresent == 2 && !memcmp(&osid.InheritedObjectTypeGuid, &id, sizeof(GUID)));
    CHECK(!memcmp(&osid.ObjectTypeGuid, &zero, sizeof(GUID)) && (void *)osid.pSid == local_system);

    pBuildTrusteeWithSidA(&group, local_system);
    EXPLICIT_ACCESS_A access, audit;
    pBuildExplicitAccessWithNameA(&access, everyone, 0x80000011u, GRANT_ACCESS, 3);
    const ACCESS_MODE both = (ACCESS_MODE)(SET_AUDIT_FAILURE | SET_AUDIT_SUCCESS);
    pBuildExplicitAccessWithNameA(&audit, system, 0x0200, both, 2);
    CHECK(access.Trustee.ptstrName == everyone && access.grfInheritance == 3);
    PSECURITY_DESCRIPTOR descriptor = NULL;
    ULONG bytes = 0, n = 0;
    CHECK(pBuildSecurityDescriptorA(odd, &group, 1, &access, 1, &audit, NULL, &bytes, &descriptor) ==
          ERROR_SUCCESS);
    CHECK(descriptor != NULL && bytes >= sizeof(SECURITY_DESCRIPTOR_RELATIVE));
    SECURITY_DESCRIPTOR_RELATIVE *sd = descriptor;
    CHECK((sd->Control & (SE_SELF_RELATIVE | SE_DACL_PRESENT | SE_SACL_PRESENT)) == 0x8014);
    CHECK(sd->Dacl && sd->Dacl <= bytes - 8 && sd->Sacl && sd->Sacl <= bytes - 8);
    PACL dacl = (PACL)((BYTE *)descriptor + sd->Dacl);
    PACL sacl = (PACL)((BYTE *)descriptor + sd->Sacl);
    PEXPLICIT_ACCESS_A d = NULL;
    PEXPLICIT_ACCESS_W s = NULL;
    CHECK(pGetExplicitEntriesFromAclW(dacl, NULL, &s) == ERROR_INVALID_PARAMETER);
    CHECK(pGetExplicitEntriesFromAclA(dacl, &n, &d) == ERROR_SUCCESS && n == 1 && d);
    CHECK(d->grfAccessMode == GRANT_ACCESS && d->grfAccessPermissions == 0x80000011u &&
          d->grfInheritance == 3);
    CHECK(d->Trustee.TrusteeForm == TRUSTEE_IS_SID && !memcmp(d->Trustee.ptstrName, world, sizeof(world)));
    CHECK(pGetExplicitEntriesFromAclW(sacl, &n, &s) == ERROR_SUCCESS && n == 1 && s);
    CHECK(s->grfAccessMode == both && s->grfAccessPermissions == 0x0200 && s->grfInheritance == 2);
    CHECK(s->Trustee.TrusteeForm == TRUSTEE_IS_SID &&
          !memcmp(s->Trustee.ptstrName, local_system, sizeof(local_system)));
    CHECK(!LocalFree(d) && !LocalFree(s));

    PTRUSTEE_A owner = NULL;
    PTRUSTEE_W primary_group = NULL;
    d = NULL;
    s = NULL;
    CHECK(pLookupSecurityDescriptorPartsA(&owner, NULL, &n, NULL, NULL, NULL, sd) == ERROR_INVALID_PARAMETER);
    CHECK(pLookupSecurityDescriptorPartsA(&owner, NULL, &n, &d, NULL, NULL, sd) == ERROR_SUCCESS && n == 1 &&
          owner && d);
    CHECK(pLookupSecurityDescriptorPartsW(NULL, &primary_group, NULL, NULL, &n, &s, sd) == ERROR_SUCCESS &&
          n == 1 && primary_group && s);
    CHECK(!LocalFree(descriptor));
    CHECK(owner->TrusteeForm == TRUSTEE_IS_NAME && !strcmp(owner->ptstrName, everyone));
    CHECK(primary_group->TrusteeForm == TRUSTEE_IS_NAME &&
          !wcscmp(primary_group->ptstrName, L"NT AUTHORITY\\SYSTEM"));
    CHECK(d->Trustee.TrusteeForm == TRUSTEE_IS_NAME && !strcmp(d->Trustee.ptstrName, everyone));
    CHECK(s->grfAccessMode == both && s->Trustee.TrusteeForm == TRUSTEE_IS_NAME &&
          !wcscmp(s->Trustee.ptstrName, primary_group->ptstrName));
    CHECK(!LocalFree(owner) && !LocalFree(primary_group) && !LocalFree(d) && !LocalFree(s));
    CHECK(FreeLibrary(module));
    puts("PASS advapi_trustee");
    return 0;
}
