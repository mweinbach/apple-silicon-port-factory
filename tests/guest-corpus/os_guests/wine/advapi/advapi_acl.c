// Standalone Win64 guest. Tests only caller-owned data, including the ninth
// argument to AddAuditAccessObjectAce. Requires no host accounts or services.
#undef _WIN32_WINNT
#include "check.h"
#include <aclapi.h>

#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(adv, #name); \
    CHECK(p##name != NULL)

int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv != NULL);
    BIND(InitializeAcl);
    BIND(IsValidAcl);
    BIND(AddAccessAllowedAceEx);
    BIND(AddAccessDeniedAce);
    BIND(AddAuditAccessObjectAce);
    BIND(AddMandatoryAce);
    BIND(GetAce);
    BIND(FindFirstFreeAce);
    BIND(GetAclInformation);
    BIND(DeleteAce);
    BIND(SetEntriesInAclA);
    BIND(GetExplicitEntriesFromAclW);
    BIND(GetEffectiveRightsFromAclA);
    BIND(GetAuditedPermissionsFromAclW);
    BIND(AddAuditAccessAceEx);
    BIND(SetEntriesInAclW);
    BIND(GetExplicitEntriesFromAclA);
    BIND(AddAce);
    BIND(AddAccessAllowedAce);
    BIND(AddAccessAllowedObjectAce);
    BIND(AddAccessDeniedAceEx);
    BIND(AddAccessDeniedObjectAce);
    BIND(AddAuditAccessAce);
    BIND(SetAclInformation);
    BIND(GetAuditedPermissionsFromAclA);
    BIND(GetEffectiveRightsFromAclW);

    BYTE bytes[130], sid[13] = {0, 1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0};
    memset(bytes, 0xa5, sizeof(bytes));
    PACL acl = (PACL)(bytes + 1);
    CHECK(!pInitializeAcl(acl, 7, ACL_REVISION) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(pInitializeAcl(acl, 128, ACL_REVISION_DS));
    CHECK(pIsValidAcl(acl) && bytes[0] == 0xa5 && bytes[129] == 0xa5);
    CHECK(pAddAccessAllowedAceEx(acl, ACL_REVISION, OBJECT_INHERIT_ACE, 0x12345678, sid + 1));
    CHECK(pAddAccessDeniedAce(acl, ACL_REVISION, 0x11, sid + 1));
    GUID type = {0xabcdef01, 0x2000, 0x3000, {1, 2, 3, 4, 5, 6, 7, 8}};
    CHECK(pAddAuditAccessObjectAce(acl, ACL_REVISION_DS, CONTAINER_INHERIT_ACE, 0x22, NULL, &type, sid + 1,
                                   FALSE, TRUE));
    void *ace = NULL;
    CHECK(pGetAce(acl, 2, &ace) && (BYTE *)ace == bytes + 49);
    const BYTE header[] = {7, 0x82, 40, 0, 0x22, 0, 0, 0, 2, 0, 0, 0};
    CHECK(!memcmp(ace, header, sizeof(header)));
    CHECK(!memcmp((BYTE *)ace + 12, &type, sizeof(type)));
    CHECK(!memcmp((BYTE *)ace + 28, sid + 1, 12));
    CHECK(pFindFirstFreeAce(acl, &ace) && ace == bytes + 89);
    ACL_SIZE_INFORMATION info;
    CHECK(pGetAclInformation(acl, &info, sizeof(info), AclSizeInformation));
    CHECK(info.AceCount == 3 && info.AclBytesInUse == 88 && info.AclBytesFree == 40);
    CHECK(!pAddMandatoryAce(acl, ACL_REVISION, 0, 8, sid + 1) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pDeleteAce(acl, 2));
    CHECK(!pGetAce(acl, 2, &ace) && GetLastError() == ERROR_INVALID_PARAMETER);
    EXPLICIT_ACCESS_A request = {0};
    request.grfAccessMode = REVOKE_ACCESS;
    request.Trustee.TrusteeForm = TRUSTEE_IS_NAME;
    request.Trustee.ptstrName = "Everyone";
    PACL merged = NULL;
    CHECK(pSetEntriesInAclA(1, &request, acl, &merged) == ERROR_SUCCESS);
    CHECK(merged && merged != acl && pIsValidAcl(merged));
    ULONG count = 0;
    PEXPLICIT_ACCESS_W list = NULL;
    CHECK(pGetExplicitEntriesFromAclW(merged, &count, &list) == ERROR_SUCCESS);
    CHECK(count == 1 && list != NULL && list[0].grfAccessMode == DENY_ACCESS);
    CHECK(list[0].grfAccessPermissions == 0x11 && list[0].Trustee.TrusteeForm == TRUSTEE_IS_SID);
    CHECK(!memcmp(list[0].Trustee.ptstrName, sid + 1, 12));
    CHECK(!LocalFree(list) && !LocalFree(merged));
    CHECK(pGetAclInformation(acl, &info, sizeof(info), AclSizeInformation) && info.AceCount == 2);
    CHECK(pInitializeAcl(acl, 128, ACL_REVISION));
    CHECK(pAddAccessDeniedAce(acl, ACL_REVISION, 2, sid + 1));
    CHECK(pAddAccessAllowedAceEx(acl, ACL_REVISION, 0, 7, sid + 1));
    ACCESS_MASK mask = 0xdeadbeef;
    request.Trustee.ptstrName = "CURRENT_USER";
    CHECK(pGetEffectiveRightsFromAclA(acl, &request.Trustee, &mask) == ERROR_SUCCESS && mask == 5);

    CHECK(pInitializeAcl(acl, 128, ACL_REVISION));
    CHECK(pAddAuditAccessAceEx(acl, ACL_REVISION, SUCCESSFUL_ACCESS_ACE_FLAG, 0x110, sid + 1, FALSE, 0x100));
    TRUSTEE_W who = {0};
    who.TrusteeForm = TRUSTEE_IS_SID;
    who.ptstrName = (LPWSTR)(sid + 1);
    ACCESS_MASK success = 0, failure = 0;
    CHECK(pGetAuditedPermissionsFromAclW(acl, &who, &success, &failure) == ERROR_SUCCESS);
    CHECK(success == 0x110 && failure == 0x110);
    success = failure = 0;
    CHECK(pGetAuditedPermissionsFromAclA(acl, &request.Trustee, &success, &failure) == ERROR_SUCCESS);
    CHECK(success == 0x110 && failure == 0x110);
    CHECK(pAddAuditAccessObjectAce(acl, ACL_REVISION_DS, OBJECT_INHERIT_ACE, 0x22, &type, NULL, sid + 1, TRUE,
                                   FALSE));
    PEXPLICIT_ACCESS_A data = NULL;
    CHECK(pGetExplicitEntriesFromAclA(acl, &count, &data) == ERROR_SUCCESS && count == 2 && data);
    CHECK(data[0].grfAccessMode == (SET_AUDIT_SUCCESS | SET_AUDIT_FAILURE));
    CHECK(data[1].Trustee.TrusteeForm == TRUSTEE_IS_OBJECTS_AND_SID);
    merged = NULL;
    CHECK(pSetEntriesInAclW(count, (PEXPLICIT_ACCESS_W)data, NULL, &merged) == ERROR_SUCCESS && merged);
    CHECK(!LocalFree(data));
    CHECK(pGetAclInformation(merged, &info, sizeof(info), AclSizeInformation));
    CHECK(info.AceCount == 2 && info.AclBytesInUse == 68);
    CHECK(!memcmp((BYTE *)merged + 8, bytes + 9, 60));
    CHECK(!LocalFree(merged));
    CHECK(pInitializeAcl(acl, 128, ACL_REVISION));
    ACL_REVISION_INFORMATION revision = {ACL_REVISION_DS};
    CHECK(pSetAclInformation(acl, &revision, sizeof(revision), AclRevisionInformation));
    CHECK(bytes[1] == ACL_REVISION_DS);
    CHECK(pAddAccessDeniedObjectAce(acl, ACL_REVISION_DS, 0, 2, &type, NULL, sid + 1));
    CHECK(pAddAccessAllowedObjectAce(acl, ACL_REVISION_DS, 0, 3, NULL, &type, sid + 1));
    CHECK(pAddAuditAccessAce(acl, ACL_REVISION_DS, 4, sid + 1, TRUE, FALSE));
    CHECK(pAddAccessDeniedAceEx(acl, ACL_REVISION_DS, OBJECT_INHERIT_ACE, 0x55, sid + 1));
    CHECK(pGetAclInformation(acl, &info, sizeof(info), AclSizeInformation));
    CHECK(info.AceCount == 4 && info.AclBytesInUse == 128 && !info.AclBytesFree);
    CHECK(bytes[9] == 6 && bytes[17] == 1 && bytes[49] == 5 && bytes[57] == 2);
    CHECK(bytes[89] == 2 && bytes[90] == SUCCESSFUL_ACCESS_ACE_FLAG);
    CHECK(bytes[109] == 1 && bytes[110] == OBJECT_INHERIT_ACE);
    CHECK(bytes[0] == 0xa5 && bytes[129] == 0xa5);

    CHECK(pInitializeAcl(acl, 128, ACL_REVISION));
    CHECK(pAddAccessAllowedAce(acl, ACL_REVISION, 0x23, sid + 1));
    BYTE raw[20];
    memcpy(raw, bytes + 9, sizeof(raw));
    raw[0] = ACCESS_DENIED_ACE_TYPE;
    raw[4] = 1;
    CHECK(pAddAce(acl, ACL_REVISION, 0, raw, sizeof(raw)));
    CHECK(!memcmp(raw, bytes + 9, sizeof(raw)));
    mask = 0xdeadbeef;
    CHECK(pGetEffectiveRightsFromAclW(acl, &who, &mask) == ERROR_SUCCESS && mask == 0x22);
    BYTE low[12] = {1, 1, 0, 0, 0, 0, 0, 16, 0, 16, 0, 0};
    CHECK(pAddMandatoryAce(acl, ACL_REVISION, 0, SYSTEM_MANDATORY_LABEL_NO_WRITE_UP, low));
    CHECK(bytes[49] == SYSTEM_MANDATORY_LABEL_ACE_TYPE && bytes[53] == 1);
    CHECK(!memcmp(bytes + 57, low, sizeof(low)));
    CHECK(FreeLibrary(adv));
    puts("PASS advapi_acl");
    return 0;
}
