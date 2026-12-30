// The child runs in the test drive's System32. Its imports must refer to
// live DLL implementations even when the parent already used those DLLs.
#include "check.h"
#include <aclapi.h>

static WCHAR root[] = L"C:\\Permission Fixture\\";
static WCHAR leaf[] = L"C:\\Permission Fixture\\child.txt";
static BYTE group[] = {1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0}; // BUILTIN\Users
static const DWORD rights = FILE_GENERIC_WRITE;

static int grant(void) {
    PSECURITY_DESCRIPTOR sd = NULL;
    PACL current = NULL, next = NULL;
    CHECK(GetNamedSecurityInfoW(root, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, NULL, NULL, &current, NULL,
                                &sd) == ERROR_SUCCESS);
    CHECK(sd && current && current->AceCount == 1);
    EXPLICIT_ACCESS_W entry = {0};
    entry.grfAccessMode = GRANT_ACCESS;
    entry.grfAccessPermissions = rights;
    entry.grfInheritance = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
    entry.Trustee.TrusteeForm = TRUSTEE_IS_SID;
    entry.Trustee.ptstrName = (LPWSTR)group;
    CHECK(SetEntriesInAclW(1, &entry, current, &next) == ERROR_SUCCESS);
    CHECK(next && next->AceCount == 2);
    CHECK(!SetNamedSecurityInfoW(root, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, NULL, NULL, next, NULL));
    CHECK(!LocalFree(next));
    // This virtual drive only supports additional grants. Neither a null
    // DACL nor a replacement which drops an existing entry can succeed.
    CHECK(SetNamedSecurityInfoW(root, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, NULL, NULL, NULL, NULL) ==
          ERROR_NOT_SUPPORTED);
    CHECK(SetNamedSecurityInfoW(root, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, NULL, NULL, current, NULL) ==
          ERROR_NOT_SUPPORTED);
    CHECK(!LocalFree(sd));
    return 0;
}

static int verify(WCHAR *path, BYTE flags) {
    PSECURITY_DESCRIPTOR sd = NULL;
    PSID owner = NULL;
    PACL acl = NULL;
    CHECK(!GetNamedSecurityInfoW(path, SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                                 &owner, NULL, &acl, NULL, &sd));
    CHECK(owner && sd && acl && acl->AceCount == 2);
    BYTE *p = (BYTE *)(acl + 1);
    int seen = 0;
    for (UINT i = 0; i < acl->AceCount; ++i) {
        ACCESS_ALLOWED_ACE *ace = (ACCESS_ALLOWED_ACE *)p;
        CHECK(ace->Header.AceType == ACCESS_ALLOWED_ACE_TYPE);
        if (EqualSid(&ace->SidStart, group)) {
            CHECK(ace->Header.AceFlags == flags && ace->Mask == rights);
            ++seen;
        } else {
            CHECK(EqualSid(&ace->SidStart, owner));
        }
        p += ace->Header.AceSize;
    }
    CHECK(seen == 1 && !LocalFree(sd));
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 1) {
        CHECK(argc == 3 && !strcmp(argv[1], "C:\\Permission Fixture\\") && !strcmp(argv[2], "grant"));
        return grant();
    }
    CHECK(CreateDirectoryW(root, NULL));
    HANDLE file = CreateFileW(leaf, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(file != INVALID_HANDLE_VALUE && CloseHandle(file));
    PACL missing = (PACL)1;
    PSECURITY_DESCRIPTOR sd = (void *)1;
    CHECK(GetNamedSecurityInfoW(L"C:\\Permission Fixture\\absent", SE_FILE_OBJECT, DACL_SECURITY_INFORMATION,
                                NULL, NULL, &missing, NULL, &sd) == ERROR_FILE_NOT_FOUND);
    CHECK(!missing && !sd);
    WCHAR cmd[] = L"\"C:\\Windows\\System32\\permission-test.exe\" \"C:\\Permission Fixture\\\\\" grant";
    STARTUPINFOW si = {.cb = sizeof(si)};
    PROCESS_INFORMATION child = {0};
    CHECK(CreateProcessW(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &child));
    CHECK(WaitForSingleObject(child.hProcess, 15000) == WAIT_OBJECT_0);
    DWORD code = ~0u;
    CHECK(GetExitCodeProcess(child.hProcess, &code) && !code);
    CHECK(CloseHandle(child.hProcess) && CloseHandle(child.hThread));
    CHECK(!verify(root, OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE));
    CHECK(!verify(leaf, INHERITED_ACE));
    CHECK(DeleteFileW(leaf) && RemoveDirectoryW(root));
    puts("PASS file_permissions");
    return 0;
}
