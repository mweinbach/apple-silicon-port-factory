#include "check.h"

typedef struct {
    BYTE AceType;
    BYTE InheritFlags;
    BYTE AceFlags;
    BYTE Pad;
    DWORD Mask;
    PSID *Sid;
} NET_ACE_DATA;

typedef char check_ace_data_size[sizeof(NET_ACE_DATA) == 16 ? 1 : -1];

#define BIND(mod, ret, sym, ...) \
    ret (WINAPI *p##sym)(__VA_ARGS__) = (void *)GetProcAddress(mod, #sym); \
    CHECK(p##sym)

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    CHECK(k32 && nt && adv && net && is_port_builtin(k32) && is_port_builtin(net));

    BIND(net, DWORD, NetApiBufferFree, void *);
    BIND(net, DWORD, NetpGetFileSecurity, LPWSTR, DWORD, void **, DWORD *);
    BIND(net, DWORD, NetpSetFileSecurity, LPWSTR, DWORD, void *);
    BIND(net, LONG, NetpCreateSecurityObject, const void *, DWORD, const void *, const void *, const void *, void **);
    BIND(net, LONG, NetpDeleteSecurityObject, void **);
    BIND(net, DWORD, NetpAccessCheck, const void *, DWORD, const void *);
    BIND(net, DWORD, NetpGetPrivilege, DWORD, const DWORD *);
    BIND(net, DWORD, NetpReleasePrivilege, void);

    BIND(adv, BOOL, OpenProcessToken, HANDLE, DWORD, HANDLE *);
    BIND(adv, BOOL, OpenThreadToken, HANDLE, DWORD, BOOL, HANDLE *);
    BIND(adv, BOOL, GetTokenInformation, HANDLE, DWORD, void *, DWORD, DWORD *);
    BIND(adv, BOOL, ImpersonateSelf, DWORD);
    BIND(adv, BOOL, ImpersonateAnonymousToken, HANDLE);
    BIND(adv, BOOL, RevertToSelf, void);
    BIND(adv, BOOL, AdjustTokenPrivileges, HANDLE, BOOL, const void *, DWORD, void *, DWORD *);
    BIND(adv, BOOL, PrivilegeCheck, HANDLE, void *, BOOL *);
    BIND(adv, BOOL, CreateRestrictedToken, HANDLE, DWORD, DWORD, const void *, DWORD, const void *, DWORD, const void *, HANDLE *);
    BIND(adv, BOOL, DuplicateTokenEx, HANDLE, DWORD, void *, DWORD, DWORD, HANDLE *);
    BIND(adv, BOOL, SetThreadToken, const HANDLE *, HANDLE);

    BIND(nt, LONG, RtlCreateSecurityDescriptor, void *, DWORD);
    BIND(nt, LONG, RtlSetOwnerSecurityDescriptor, void *, const void *, BYTE);
    BIND(nt, LONG, RtlSetDaclSecurityDescriptor, void *, BYTE, const void *, BYTE);
    BIND(nt, LONG, RtlAbsoluteToSelfRelativeSD, const void *, void *, DWORD *);

    // -----------------------------------------------------------------------
    // 1. NetpGetFileSecurity / NetpSetFileSecurity (guest-local metadata)
    // -----------------------------------------------------------------------
    WCHAR dir[MAX_PATH], path[MAX_PATH], missing[MAX_PATH];
    DWORD dlen = GetTempPathW(MAX_PATH, dir);
    CHECK(dlen > 0 && dlen < MAX_PATH - 32);
    wcscpy(path, dir);
    wcscat(path, L"zero_netsecurity.dat");
    wcscpy(missing, dir);
    wcscat(missing, L"zero_netsecurity_missing.dat");

    HANDLE f = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD wrote = 0;
    CHECK(WriteFile(f, "ok", 2, &wrote, NULL) && wrote == 2);
    CHECK(CloseHandle(f));

    BYTE sd_raw[10], len_raw[6];
    memset(sd_raw, 0x55, sizeof(sd_raw));
    memset(len_raw, 0x66, sizeof(len_raw));
    void **sd_out = (void **)(void *)(sd_raw + 1);
    DWORD *len_out = (DWORD *)(void *)(len_raw + 1);

    SetLastError(0x4142);
    CHECK(pNetpGetFileSecurity(path, 7, NULL, len_out) == ERROR_INVALID_PARAMETER);
    CHECK(pNetpGetFileSecurity(path, 7, sd_out, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pNetpGetFileSecurity(NULL, 7, sd_out, len_out) == ERROR_INVALID_PARAMETER);
    CHECK(pNetpGetFileSecurity(missing, 7, sd_out, len_out) == ERROR_FILE_NOT_FOUND);
    CHECK(pNetpGetFileSecurity(path, 8, sd_out, len_out) == ERROR_PRIVILEGE_NOT_HELD);
    CHECK(sd_raw[0] == 0x55 && sd_raw[9] == 0x55 && len_raw[0] == 0x66 && len_raw[5] == 0x66);

    CHECK(pNetpGetFileSecurity(path, 7, sd_out, len_out) == 0);
    void *file_sd = NULL;
    DWORD file_sd_len = 0;
    memcpy(&file_sd, sd_raw + 1, 8);
    memcpy(&file_sd_len, len_raw + 1, 4);
    CHECK(file_sd != NULL && file_sd_len >= 20);
    CHECK(((BYTE *)file_sd)[0] == 1 && (((BYTE *)file_sd)[3] & 0x80));
    CHECK(sd_raw[0] == 0x55 && sd_raw[9] == 0x55 && len_raw[0] == 0x66 && len_raw[5] == 0x66);
    CHECK(GetLastError() == 0x4142);
    CHECK(pNetApiBufferFree(file_sd) == 0);

    BYTE abs_sd[40], empty_acl[8] = {2, 0, 8, 0, 0, 0, 0, 0};
    CHECK(pRtlCreateSecurityDescriptor(abs_sd, 1) == 0);
    CHECK(pRtlSetDaclSecurityDescriptor(abs_sd, 1, empty_acl, 0) == 0);
    DWORD rel_len = 0;
    pRtlAbsoluteToSelfRelativeSD(abs_sd, NULL, &rel_len);
    CHECK(rel_len == 28);
    BYTE rel_buf[32];
    memset(rel_buf, 0x77, sizeof(rel_buf));
    CHECK(pRtlAbsoluteToSelfRelativeSD(abs_sd, rel_buf + 1, &rel_len) == 0);
    CHECK(pNetpSetFileSecurity(path, 4, rel_buf + 1) == 0);
    CHECK(pNetpGetFileSecurity(path, 4, sd_out, len_out) == 0);
    memcpy(&file_sd, sd_raw + 1, 8);
    memcpy(&file_sd_len, len_raw + 1, 4);
    CHECK(file_sd != NULL && file_sd_len == 28);
    CHECK(pNetApiBufferFree(file_sd) == 0);

    const BYTE admin_sid[16] = {1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0};
    const BYTE users_sid[16] = {1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 2, 0, 0};
    const BYTE world_sid[12] = {1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0};
    BYTE foreign_sd[40];
    CHECK(pRtlCreateSecurityDescriptor(foreign_sd, 1) == 0);
    CHECK(pRtlSetOwnerSecurityDescriptor(foreign_sd, admin_sid, 0) == 0);
    CHECK(pNetpSetFileSecurity(path, 1, foreign_sd) == ERROR_INVALID_OWNER);
    CHECK(pNetpSetFileSecurity(path, 8, foreign_sd) == ERROR_PRIVILEGE_NOT_HELD);
    CHECK(pNetpSetFileSecurity(path, 4, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pNetpSetFileSecurity(missing, 4, rel_buf + 1) == ERROR_FILE_NOT_FOUND);
    CHECK(GetLastError() == 0x4142);
    CHECK(DeleteFileW(path));

    // -----------------------------------------------------------------------
    // 2. NetpCreateSecurityObject / NetpAccessCheck / NetpDeleteSecurityObject
    // -----------------------------------------------------------------------
    HANDLE proc_tok = NULL;
    CHECK(pOpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &proc_tok));
    BYTE user_buf[128];
    DWORD user_len = 0;
    CHECK(pGetTokenInformation(proc_tok, TokenUser, user_buf, sizeof(user_buf), &user_len));
    PSID user_sid = *(PSID *)user_buf;
    PSID world_ptr = (PSID)world_sid;

    NET_ACE_DATA aces[2] = {
        {1, 0, 0, 0, GENERIC_WRITE, &world_ptr},
        {0, 0, 0, 0, GENERIC_READ, &user_sid},
    };
    BYTE ace_raw[1 + sizeof(aces) + 1];
    memset(ace_raw, 0xaa, sizeof(ace_raw));
    memcpy(ace_raw + 1, aces, sizeof(aces));

    const DWORD generic_map[4] = {0x00020001, 0x00020002, 0x00020004, 0x000f0007};
    BYTE map_raw[18];
    memset(map_raw, 0xbb, sizeof(map_raw));
    memcpy(map_raw + 1, generic_map, 16);

    BYTE obj_raw[10];
    memset(obj_raw, 0xee, sizeof(obj_raw));
    void **obj_slot = (void **)(void *)(obj_raw + 1);

    CHECK(pNetpCreateSecurityObject(ace_raw + 1, 2, admin_sid, users_sid, map_raw + 1, obj_slot) == (LONG)0xc000005a);
    for (int i = 0; i < 10; i++) CHECK(obj_raw[i] == 0xee);

    NET_ACE_DATA audit_ace = {2, 0, 0x40, 0, GENERIC_READ, &world_ptr};
    CHECK(pNetpCreateSecurityObject(&audit_ace, 1, user_sid, users_sid, map_raw + 1, obj_slot) == (LONG)0xc0000061);
    for (int i = 0; i < 10; i++) CHECK(obj_raw[i] == 0xee);

    CHECK(pNetpCreateSecurityObject(ace_raw + 1, 2, user_sid, users_sid, NULL, obj_slot) == (LONG)0xc000000d);
    CHECK(pNetpCreateSecurityObject(ace_raw + 1, 2, user_sid, users_sid, map_raw + 1, NULL) == (LONG)0xc000000d);
    CHECK(pNetpCreateSecurityObject(ace_raw + 1, 2, user_sid, users_sid, map_raw + 1, obj_slot) == 0);
    CHECK(obj_raw[0] == 0xee && obj_raw[9] == 0xee);
    void *sec_obj = NULL;
    memcpy(&sec_obj, obj_raw + 1, 8);
    CHECK(sec_obj != NULL);

    CHECK(pNetpAccessCheck(sec_obj, GENERIC_READ, map_raw + 1) == ERROR_NO_TOKEN);
    CHECK(pImpersonateSelf(SecurityImpersonation));
    CHECK(pNetpAccessCheck(sec_obj, GENERIC_READ, map_raw + 1) == 0);
    CHECK(pNetpAccessCheck(sec_obj, GENERIC_WRITE, map_raw + 1) == ERROR_ACCESS_DENIED);
    CHECK(pNetpAccessCheck(sec_obj, GENERIC_ALL, map_raw + 1) == ERROR_ACCESS_DENIED);
    CHECK(pNetpAccessCheck(NULL, GENERIC_READ, map_raw + 1) == ERROR_INVALID_PARAMETER);
    CHECK(pNetpAccessCheck(sec_obj, GENERIC_READ, NULL) == ERROR_INVALID_PARAMETER);

    CHECK(pImpersonateAnonymousToken(GetCurrentThread()));
    CHECK(pNetpAccessCheck(sec_obj, GENERIC_READ, map_raw + 1) == ERROR_CANT_OPEN_ANONYMOUS);
    CHECK(pRevertToSelf());
    CHECK(pNetpAccessCheck(sec_obj, GENERIC_READ, map_raw + 1) == ERROR_NO_TOKEN);
    CHECK(pNetpDeleteSecurityObject(obj_slot) == 0);

    // -----------------------------------------------------------------------
    // 3. NetpGetPrivilege / NetpReleasePrivilege (rights-enforcing, no elevation)
    // -----------------------------------------------------------------------
    CHECK(pNetpGetPrivilege(0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pNetpGetPrivilege(1, NULL) == ERROR_INVALID_PARAMETER);

    BYTE priv_raw[6];
    memset(priv_raw, 0x33, sizeof(priv_raw));
    DWORD backup_priv = 17, notify_priv = 23;
    memcpy(priv_raw + 1, &backup_priv, 4);
    CHECK(pNetpGetPrivilege(1, (const DWORD *)(void *)(priv_raw + 1)) == ERROR_NOT_ALL_ASSIGNED);
    HANDLE tok = NULL;
    CHECK(!pOpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &tok) && GetLastError() == ERROR_NO_TOKEN);

    memcpy(priv_raw + 1, &notify_priv, 4);
    CHECK(pNetpGetPrivilege(1, (const DWORD *)(void *)(priv_raw + 1)) == 0);
    CHECK(pOpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &tok) && tok != NULL);
    CHECK(CloseHandle(tok));
    CHECK(pNetpReleasePrivilege() == 0);
    CHECK(!pOpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &tok) && GetLastError() == ERROR_NO_TOKEN);
    CHECK(pNetpReleasePrivilege() == 0);

    // Pre-existing impersonation with SeChangeNotifyPrivilege disabled: atomic failure + restore.
    CHECK(pImpersonateSelf(SecurityImpersonation));
    CHECK(pOpenThreadToken(GetCurrentThread(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, FALSE, &tok));
    DWORD disable_req[4] = {1, 23, 0, 0};
    CHECK(pAdjustTokenPrivileges(tok, FALSE, disable_req, 0, NULL, NULL));

    DWORD mixed[2] = {23, 8};
    CHECK(pNetpGetPrivilege(2, mixed) == ERROR_NOT_ALL_ASSIGNED);
    DWORD pset[5] = {1, 1, 23, 0, 0};
    BOOL has_priv = TRUE;
    CHECK(pPrivilegeCheck(tok, pset, &has_priv) && !has_priv);

    CHECK(pNetpGetPrivilege(1, (const DWORD *)(void *)(priv_raw + 1)) == 0);
    pset[4] = 0;
    CHECK(pPrivilegeCheck(tok, pset, &has_priv) && has_priv);

    CHECK(pNetpReleasePrivilege() == 0);
    pset[4] = 0;
    CHECK(pPrivilegeCheck(tok, pset, &has_priv) && !has_priv);
    CHECK(CloseHandle(tok));

    // Restricted token without privileges cannot be bypassed.
    HANDLE restricted = NULL, imp_restricted = NULL;
    DWORD remove_notify[3] = {notify_priv, 0, 0};
    CHECK(pCreateRestrictedToken(proc_tok, 0, 0, NULL, 1, remove_notify, 0, NULL, &restricted));
    CHECK(pDuplicateTokenEx(restricted, MAXIMUM_ALLOWED, NULL, SecurityImpersonation, TokenImpersonation, &imp_restricted));
    CHECK(pSetThreadToken(NULL, imp_restricted));
    CHECK(pNetpGetPrivilege(1, (const DWORD *)(void *)(priv_raw + 1)) == ERROR_NOT_ALL_ASSIGNED);
    CHECK(pRevertToSelf());

    CHECK(CloseHandle(imp_restricted));
    CHECK(CloseHandle(restricted));
    CHECK(CloseHandle(proc_tok));
    CHECK(FreeLibrary(net) && FreeLibrary(adv));

    puts("PASS zero_netsecurity");
    return 0;
}
