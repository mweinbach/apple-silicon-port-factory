// Exercise the guest's token security store and the 16-slot native
// by-type audit ABI. No external account, audit log or pipe is used.
#undef _WIN32_WINNT
#include "check.h"

typedef struct { USHORT length, capacity; WCHAR *data; } NT_NAME;
typedef struct { USHORT level, reserved; GUID *guid; } NT_OBJECT;
#define NT_CALL(name, ...) LONG (WINAPI *p##name)(__VA_ARGS__) = \
    (void *)GetProcAddress(nt, #name); CHECK(p##name)
#define NT_CODE(x) ((LONG)(x##u))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll"), adv = LoadLibraryW(L"advapi32.dll");
    CHECK(nt && adv && is_port_builtin(adv));
    NT_CALL(NtOpenProcessToken, HANDLE, DWORD, PHANDLE);
    NT_CALL(NtDuplicateToken, HANDLE, DWORD, const void *, BYTE, DWORD, PHANDLE);
    NT_CALL(NtQuerySecurityObject, HANDLE, DWORD, void *, DWORD, DWORD *);
    NT_CALL(NtSetSecurityObject, HANDLE, DWORD, const void *);
    NT_CALL(RtlDefaultNpAcl, PACL *);
    NT_CALL(NtAccessCheckAndAuditAlarm, NT_NAME *, HANDLE, NT_NAME *, NT_NAME *,
            PVOID, DWORD, GENERIC_MAPPING *, BYTE, DWORD *, LONG *, BYTE *);
    NT_CALL(NtAccessCheckByTypeAndAuditAlarm, NT_NAME *, HANDLE, NT_NAME *, NT_NAME *,
            PVOID, PSID, DWORD, DWORD, DWORD, NT_OBJECT *, DWORD,
            GENERIC_MAPPING *, BYTE, DWORD *, LONG *, BYTE *);
    NT_CALL(NtCloseObjectAuditAlarm, NT_NAME *, HANDLE, BYTE);
    NT_CALL(NtCreateToken, PHANDLE, DWORD, PVOID, DWORD, PLUID, LARGE_INTEGER *, TOKEN_USER *,
            TOKEN_GROUPS *, TOKEN_PRIVILEGES *, TOKEN_OWNER *, TOKEN_PRIMARY_GROUP *,
            TOKEN_DEFAULT_DACL *, TOKEN_SOURCE *);
    NT_CALL(NtCreateLowBoxToken, PHANDLE, HANDLE, DWORD, PVOID, PSID, DWORD,
            SID_AND_ATTRIBUTES *, DWORD, PHANDLE);
    NT_CALL(RtlImpersonateSelf, DWORD);
    NT_CALL(NtClose, HANDLE);
    BYTE (WINAPI *free_heap)(HANDLE, DWORD, PVOID) = (void *)GetProcAddress(nt, "RtlFreeHeap");
    BOOL (WINAPI *revert)(void) = (void *)GetProcAddress(adv, "RevertToSelf");
    CHECK(free_heap && revert);
    const HANDLE process = (HANDLE)(LONG_PTR)-1;
    HANDLE original = NULL, copy = NULL, denied = NULL;
    CHECK(pNtOpenProcessToken(process, TOKEN_DUPLICATE | TOKEN_QUERY | WRITE_DAC | READ_CONTROL, &original) == 0);
    CHECK(pNtDuplicateToken(original, 0, NULL, 0, TokenPrimary, &copy) == 0);
    PACL acl = NULL;
    CHECK(pRtlDefaultNpAcl(&acl) == 0 && acl && acl->AclRevision == ACL_REVISION);
    CHECK(acl->AceCount == 5 && acl->AclSize == 112);
    SECURITY_DESCRIPTOR sd = {0};
    sd.Revision = SECURITY_DESCRIPTOR_REVISION;
    sd.Control = SE_DACL_PRESENT;
    sd.Dacl = acl;
    CHECK(pNtSetSecurityObject(copy, DACL_SECURITY_INFORMATION, &sd) == 0);
    DWORD length = 0;
    BYTE record[134];
    memset(record, 0xcd, sizeof(record));
    CHECK(pNtQuerySecurityObject(copy, DACL_SECURITY_INFORMATION, record+1, 131, &length) == NT_CODE(0xc0000023));
    CHECK(length == 132 && record[1] == 0xcd && record[132] == 0xcd);
    CHECK(pNtQuerySecurityObject(copy, DACL_SECURITY_INFORMATION, record+1, length, &length) == 0);
    CHECK(record[0] == 0xcd && record[133] == 0xcd);
    CHECK(!memcmp(record+21, acl, 112));
    CHECK(free_heap(GetProcessHeap(), 0, acl) != 0);
    CHECK(pNtQuerySecurityObject(copy, SACL_SECURITY_INFORMATION, NULL, 0, &length) == NT_CODE(0xc0000061));

    // Privilege and AppContainer checks may not manufacture a token.
    CHECK(pNtCreateToken(&denied, TOKEN_QUERY, NULL, TokenPrimary, NULL, NULL, NULL,
                         NULL, NULL, NULL, NULL, NULL, NULL) == NT_CODE(0xc0000061));
    CHECK(!denied);
    BYTE package[40] = {1,8,0,0,0,0,0,15,2};
    CHECK(pNtCreateLowBoxToken(&denied, original, TOKEN_QUERY, NULL, package, 0,
                               NULL, 0, NULL) == NT_CODE(0xc00000bb));
    CHECK(!denied && pNtClose(copy) == 0 && pNtClose(original) == 0);

    // A counted name has no terminator. The access mask grants only bit 0.
    WCHAR label[] = {L'A', L'B'};
    NT_NAME name = {2, sizeof(label), label};
    BYTE user[12] = {1,1,0,0,0,0,0,5,232,3};
    BYTE allow[28] = {2,0,28,0,1,0,0,0, 0,0,20,0,1,0,0,0, 1,1,0,0,0,0,0,1};
    sd.Owner = user;
    sd.Group = user;
    sd.Dacl = (PACL)(void *)allow;
    GUID type = {0xa, 0xb, 0xc, {1,2,3,4,5,6,7,8}};
    NT_OBJECT object = {0,0,&type};
    GENERIC_MAPPING map = {1,2,4,7};
    BYTE on_close[3] = {0xac,0xac,0xac};
    DWORD mask = 0x77777777;
    LONG decision = 0x77777777;
    CHECK(pRtlImpersonateSelf(SecurityImpersonation) == 0);
    SetLastError(0x1234);
    CHECK(pNtAccessCheckAndAuditAlarm(&name, NULL, &name, &name, &sd, 1, &map, 0,
                                      &mask, &decision, on_close+1) == NT_CODE(0xc0000061));
    CHECK(pNtCloseObjectAuditAlarm(&name, NULL, 1) == NT_CODE(0xc0000061));
#define CHECK_ACCESS(desired, flags) pNtAccessCheckByTypeAndAuditAlarm( \
    &name, NULL, &name, &name, &sd, NULL, desired, 0, flags, &object, 1, \
    &map, 0, &mask, &decision, on_close+1)
    CHECK(CHECK_ACCESS(1, 0) == NT_CODE(0xc0000061));
    CHECK(mask == 0x77777777 && decision == 0x77777777 && on_close[1] == 0xac);
    CHECK(CHECK_ACCESS(1, AUDIT_ALLOW_NO_PRIVILEGE) == 0);
    CHECK(mask == 1 && decision == 0 && on_close[1] == 0);
    CHECK(CHECK_ACCESS(2, AUDIT_ALLOW_NO_PRIVILEGE) == 0);
    CHECK(mask == 0 && decision == NT_CODE(0xc0000022) && on_close[1] == 0);
    CHECK(on_close[0] == 0xac && on_close[2] == 0xac);
    CHECK(GetLastError() == 0x1234);
    CHECK(revert());
    puts("PASS vulkan_nt_token_audit");
    return 0;
}
