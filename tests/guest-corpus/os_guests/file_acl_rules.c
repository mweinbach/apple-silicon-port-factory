// Bound the virtual file ACL surface and check that updates are keyed to
// file identity and reapplied to existing and newly created descendants.
#include "check.h"
#include <aclapi.h>
static BYTE everyone[] = {1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0};
static wchar_t top[] = L"C:\\Grant objects";
static wchar_t nested[] = L"C:\\Grant objects\\Folder";
static wchar_t leaf[] = L"C:\\Grant objects\\Folder\\note.txt";
static wchar_t other[] = L"C:\\Grant objects\\other.txt";
static wchar_t after[] = L"C:\\Grant objects\\new.txt";
static wchar_t aside[] = L"C:\\Other guest record";
static DWORD dacl_for(WCHAR *name, PACL *acl, void **sd) {
    return GetNamedSecurityInfoW(name, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, NULL, NULL,
                                 acl, NULL, sd);
}

static int inspect(WCHAR *name, int count, int expected, DWORD mask) {
    PACL acl = NULL;
    void *sd = NULL;
    CHECK(!dacl_for(name, &acl, &sd));
    CHECK(sd && acl && acl->AceCount == count);
    int found = 0;
    for (int i = 0; i < count; ++i) {
        ACCESS_ALLOWED_ACE *a = NULL;
        CHECK(GetAce(acl, i, (void **)&a));
        CHECK(a && a->Header.AceType == ACCESS_ALLOWED_ACE_TYPE);
        if (EqualSid(&a->SidStart, everyone)) {
            ++found;
            CHECK(a->Header.AceFlags == expected && a->Mask == mask);
        }
    }
    CHECK(found == (expected < 0 ? 0 : 1));
    CHECK(!LocalFree(sd));
    return 0;
}

static HANDLE create(WCHAR *name) {
    return CreateFileW(name, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                       NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
}

static DWORD grant(WCHAR *name, PACL acl) {
    return SetNamedSecurityInfoW(name, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, NULL, NULL, acl, NULL);
}

int main(void) {
    CHECK(CreateDirectoryW(top, NULL) && CreateDirectoryW(nested, NULL));
    HANDLE h = create(leaf);
    CHECK(h != INVALID_HANDLE_VALUE && CloseHandle(h));
    h = create(other);
    CHECK(h != INVALID_HANDLE_VALUE && CloseHandle(h));
    h = create(aside);
    CHECK(h != INVALID_HANDLE_VALUE && CloseHandle(h));
    CHECK(!inspect(leaf, 1, -1, 0));
    PACL old = NULL;
    void *sd = NULL;
    CHECK(!dacl_for(top, &old, &sd));
    CHECK(sd && old && old->AceCount == 1);
    EXPLICIT_ACCESS_W req = {0};
    req.Trustee.TrusteeForm = TRUSTEE_IS_SID;
    req.Trustee.ptstrName = (LPWSTR)everyone;
    req.grfAccessMode = GRANT_ACCESS;
    req.grfAccessPermissions = FILE_GENERIC_READ;
    req.grfInheritance = OBJECT_INHERIT_ACE;
    PACL out = NULL;
    CHECK(SetEntriesInAclW(1, &req, old, &out) == ERROR_SUCCESS);
    CHECK(out && out->AceCount == 2);
    CHECK(!grant(top, out));
    CHECK(!inspect(top, 2, OBJECT_INHERIT_ACE, FILE_GENERIC_READ));
    CHECK(!inspect(nested, 2, OBJECT_INHERIT_ACE | INHERITED_ACE | INHERIT_ONLY_ACE, FILE_GENERIC_READ));
    CHECK(!inspect(leaf, 2, INHERITED_ACE, FILE_GENERIC_READ));
    CHECK(!inspect(other, 2, INHERITED_ACE, FILE_GENERIC_READ));
    CHECK(!inspect(aside, 1, -1, 0));
    h = create(after);
    CHECK(h != INVALID_HANDLE_VALUE && CloseHandle(h));
    CHECK(!inspect(after, 2, INHERITED_ACE, FILE_GENERIC_READ));
    CHECK(grant(top, NULL) == ERROR_NOT_SUPPORTED);
    CHECK(grant(top, old) == ERROR_NOT_SUPPORTED);
    BYTE acl_bytes[128];
    CHECK(InitializeAcl((PACL)acl_bytes, sizeof(acl_bytes), ACL_REVISION));
    CHECK(grant(top, (PACL)acl_bytes) == ERROR_NOT_SUPPORTED);
    CHECK(AddAccessDeniedAce((PACL)acl_bytes, ACL_REVISION, FILE_READ_DATA, everyone));
    CHECK(grant(top, (PACL)acl_bytes) == ERROR_NOT_SUPPORTED);
    HANDLE query = CreateFileW(leaf, READ_CONTROL, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                              NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(query != INVALID_HANDLE_VALUE);
    PACL acl = NULL;
    void *raw = NULL;
    CHECK(!GetSecurityInfo(query, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, NULL, NULL, &acl, NULL, &raw));
    CHECK(acl && acl->AceCount == 2);
    CHECK(SetSecurityInfo(query, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, NULL, NULL, out, NULL) == ERROR_ACCESS_DENIED);
    CHECK(CloseHandle(query));
    // WRITE_DAC does not imply READ_CONTROL. Reapplying the same descriptor
    // through a writer must preserve the explicit/inherited distinction.
    HANDLE writer = CreateFileW(top, WRITE_DAC, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                                 NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
    CHECK(writer != INVALID_HANDLE_VALUE);
    PACL filtered = NULL;
    void *unused = NULL;
    CHECK(GetSecurityInfo(writer, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, NULL, NULL, &filtered,
                          NULL, &unused) == ERROR_ACCESS_DENIED);
    CHECK(!SetSecurityInfo(writer, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, NULL, NULL, out, NULL));
    CHECK(CloseHandle(writer));
    CHECK(!grant(leaf, acl));
    CHECK(!LocalFree(raw));
    CHECK(!inspect(leaf, 2, INHERITED_ACE, FILE_GENERIC_READ));
    BYTE tmp[256];
    DWORD n;
    CHECK(GetFileSecurityW(top, DACL_SECURITY_INFORMATION, tmp, sizeof(tmp), &n));
    BOOL present, inherited;
    CHECK(GetSecurityDescriptorDacl(tmp, &present, &acl, &inherited) && present && acl && acl->AceCount == 2);
    CHECK(SetFileSecurityW(top, DACL_SECURITY_INFORMATION, tmp));
    CHECK(!inspect(leaf, 2, INHERITED_ACE, FILE_GENERIC_READ));
    CHECK(!LocalFree(sd) && !LocalFree(out));
    CHECK(DeleteFileW(other) && DeleteFileW(leaf) && DeleteFileW(after));
    CHECK(RemoveDirectoryW(nested));
    // Explicit grants follow the object across a rename and must not leak
    // to a replacement created with the same name.
    WCHAR moved[] = L"C:\\Moved grant";
    CHECK(MoveFileExW(top, moved, 0));
    CHECK(!inspect(moved, 2, OBJECT_INHERIT_ACE, FILE_GENERIC_READ));
    CHECK(CreateDirectoryW(top, NULL));
    CHECK(!inspect(top, 1, -1, 0));
    CHECK(RemoveDirectoryW(moved) && RemoveDirectoryW(top) && DeleteFileW(aside));
    puts("PASS file_acl_rules");
    return 0;
}
