// Dynamic Win64 guest verification for advapi32.dll Lsa*TrustedDomain* exports
// and LsaDelete integration across the shared guest-local TDO store.
#undef _WIN32_WINNT
#include "check.h"
#include <ntsecapi.h>
#include <stddef.h>

#define ST_SUCCESS               0x00000000UL
#define ST_MORE_ENTRIES          0x00000105UL
#define ST_NO_MORE_ENTRIES       0x8000001AUL
#define ST_INVALID_INFO_CLASS    0xC0000003UL
#define ST_INVALID_HANDLE        0xC0000008UL
#define ST_INVALID_PARAMETER     0xC000000DUL
#define ST_ACCESS_DENIED         0xC0000022UL
#define ST_OBJECT_NAME_NOT_FOUND 0xC0000034UL
#define ST_OBJECT_NAME_COLLISION 0xC0000035UL
#define ST_INVALID_SID           0xC0000078UL

#define TRUSTED_QUERY_DOMAIN_NAME 0x00000001UL
#define TRUSTED_QUERY_CONTROLLERS 0x00000002UL
#define TRUSTED_SET_CONTROLLERS   0x00000004UL
#define TRUSTED_QUERY_POSIX       0x00000008UL
#define TRUSTED_SET_POSIX         0x00000010UL
#define TRUSTED_SET_AUTH          0x00000020UL
#define TRUSTED_QUERY_AUTH        0x00000040UL
#define TRUSTED_READ              (STANDARD_RIGHTS_READ | TRUSTED_QUERY_DOMAIN_NAME)
#define TRUSTED_ALL_ACCESS        (STANDARD_RIGHTS_REQUIRED | 0x0000007FUL)

_Static_assert(sizeof(LSA_TRUST_INFORMATION) == 24, "LSA_TRUST_INFORMATION size");
_Static_assert(offsetof(LSA_TRUST_INFORMATION, Name) == 0, "LSA_TRUST_INFORMATION.Name");
_Static_assert(offsetof(LSA_TRUST_INFORMATION, Sid) == 16, "LSA_TRUST_INFORMATION.Sid");
_Static_assert(sizeof(TRUSTED_DOMAIN_NAME_INFO) == 16, "TRUSTED_DOMAIN_NAME_INFO size");
_Static_assert(sizeof(TRUSTED_CONTROLLERS_INFO) == 16, "TRUSTED_CONTROLLERS_INFO size");
_Static_assert(offsetof(TRUSTED_CONTROLLERS_INFO, Names) == 8, "TRUSTED_CONTROLLERS_INFO.Names");
_Static_assert(sizeof(TRUSTED_POSIX_OFFSET_INFO) == 4, "TRUSTED_POSIX_OFFSET_INFO size");
_Static_assert(sizeof(TRUSTED_PASSWORD_INFO) == 32, "TRUSTED_PASSWORD_INFO size");
_Static_assert(offsetof(TRUSTED_PASSWORD_INFO, OldPassword) == 16, "TRUSTED_PASSWORD_INFO.OldPassword");
_Static_assert(sizeof(TRUSTED_DOMAIN_INFORMATION_EX) == 56, "TRUSTED_DOMAIN_INFORMATION_EX size");
_Static_assert(offsetof(TRUSTED_DOMAIN_INFORMATION_EX, FlatName) == 16, "EX.FlatName");
_Static_assert(offsetof(TRUSTED_DOMAIN_INFORMATION_EX, Sid) == 32, "EX.Sid");
_Static_assert(offsetof(TRUSTED_DOMAIN_INFORMATION_EX, TrustDirection) == 40, "EX.TrustDirection");
_Static_assert(offsetof(TRUSTED_DOMAIN_INFORMATION_EX, TrustType) == 44, "EX.TrustType");
_Static_assert(offsetof(TRUSTED_DOMAIN_INFORMATION_EX, TrustAttributes) == 48, "EX.TrustAttributes");
_Static_assert(sizeof(LSA_AUTH_INFORMATION) == 24, "LSA_AUTH_INFORMATION size");
_Static_assert(offsetof(LSA_AUTH_INFORMATION, AuthType) == 8, "LSA_AUTH_INFORMATION.AuthType");
_Static_assert(offsetof(LSA_AUTH_INFORMATION, AuthInfoLength) == 12, "LSA_AUTH_INFORMATION.AuthInfoLength");
_Static_assert(offsetof(LSA_AUTH_INFORMATION, AuthInfo) == 16, "LSA_AUTH_INFORMATION.AuthInfo");
_Static_assert(sizeof(TRUSTED_DOMAIN_AUTH_INFORMATION) == 48, "TRUSTED_DOMAIN_AUTH_INFORMATION size");
_Static_assert(offsetof(TRUSTED_DOMAIN_AUTH_INFORMATION, IncomingAuthenticationInformation) == 8, "AUTH.In");
_Static_assert(offsetof(TRUSTED_DOMAIN_AUTH_INFORMATION, IncomingPreviousAuthenticationInformation) == 16, "AUTH.InPrev");
_Static_assert(offsetof(TRUSTED_DOMAIN_AUTH_INFORMATION, OutgoingAuthInfos) == 24, "AUTH.OutCount");
_Static_assert(offsetof(TRUSTED_DOMAIN_AUTH_INFORMATION, OutgoingAuthenticationInformation) == 32, "AUTH.Out");
_Static_assert(offsetof(TRUSTED_DOMAIN_AUTH_INFORMATION, OutgoingPreviousAuthenticationInformation) == 40, "AUTH.OutPrev");
_Static_assert(sizeof(TRUSTED_DOMAIN_FULL_INFORMATION) == 112, "TRUSTED_DOMAIN_FULL_INFORMATION size");
_Static_assert(offsetof(TRUSTED_DOMAIN_FULL_INFORMATION, PosixOffset) == 56, "FULL.PosixOffset");
_Static_assert(offsetof(TRUSTED_DOMAIN_FULL_INFORMATION, AuthInformation) == 64, "FULL.AuthInformation");
_Static_assert(sizeof(TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES) == 4, "ENCTYPES size");

typedef NTSTATUS (WINAPI *create_td_fn)(LSA_HANDLE, PLSA_TRUST_INFORMATION, ACCESS_MASK, PLSA_HANDLE);
typedef NTSTATUS (WINAPI *create_td_ex_fn)(LSA_HANDLE, PTRUSTED_DOMAIN_INFORMATION_EX, PTRUSTED_DOMAIN_AUTH_INFORMATION, ACCESS_MASK, PLSA_HANDLE);
typedef NTSTATUS (WINAPI *open_td_fn)(LSA_HANDLE, PSID, ACCESS_MASK, PLSA_HANDLE);
typedef NTSTATUS (WINAPI *open_td_name_fn)(LSA_HANDLE, PLSA_UNICODE_STRING, ACCESS_MASK, PLSA_HANDLE);
typedef NTSTATUS (WINAPI *query_td_fn)(LSA_HANDLE, TRUSTED_INFORMATION_CLASS, PVOID *);
typedef NTSTATUS (WINAPI *query_td_sid_fn)(LSA_HANDLE, PSID, TRUSTED_INFORMATION_CLASS, PVOID *);
typedef NTSTATUS (WINAPI *query_td_name_fn)(LSA_HANDLE, PLSA_UNICODE_STRING, TRUSTED_INFORMATION_CLASS, PVOID *);
typedef NTSTATUS (WINAPI *set_td_fn)(LSA_HANDLE, TRUSTED_INFORMATION_CLASS, PVOID);
typedef NTSTATUS (WINAPI *set_td_sid_fn)(LSA_HANDLE, PSID, TRUSTED_INFORMATION_CLASS, PVOID);
typedef NTSTATUS (WINAPI *set_td_name_fn)(LSA_HANDLE, PLSA_UNICODE_STRING, TRUSTED_INFORMATION_CLASS, PVOID);
typedef NTSTATUS (WINAPI *enum_td_fn)(LSA_HANDLE, PLSA_ENUMERATION_HANDLE, PVOID *, ULONG, PULONG);
typedef NTSTATUS (WINAPI *delete_td_fn)(LSA_HANDLE, PSID);
typedef NTSTATUS (WINAPI *delete_obj_fn)(LSA_HANDLE);

static void write_ptr(BYTE *slot, void *val) {
    memcpy(slot, &val, sizeof(val));
}

static void *read_ptr(const BYTE *slot) {
    void *val = NULL;
    memcpy(&val, slot, sizeof(val));
    return val;
}

int main(void) {
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(adv != NULL && is_port_builtin(adv));

    __typeof__(&LsaOpenPolicy) pOpenPolicy = (void *)GetProcAddress(adv, "LsaOpenPolicy");
    __typeof__(&LsaClose) pClose = (void *)GetProcAddress(adv, "LsaClose");
    __typeof__(&LsaFreeMemory) pFree = (void *)GetProcAddress(adv, "LsaFreeMemory");
    create_td_fn pCreate = (create_td_fn)(void *)GetProcAddress(adv, "LsaCreateTrustedDomain");
    create_td_ex_fn pCreateEx = (create_td_ex_fn)(void *)GetProcAddress(adv, "LsaCreateTrustedDomainEx");
    open_td_fn pOpen = (open_td_fn)(void *)GetProcAddress(adv, "LsaOpenTrustedDomain");
    open_td_name_fn pOpenName = (open_td_name_fn)(void *)GetProcAddress(adv, "LsaOpenTrustedDomainByName");
    query_td_fn pQuery = (query_td_fn)(void *)GetProcAddress(adv, "LsaQueryInfoTrustedDomain");
    query_td_sid_fn pQuerySid = (query_td_sid_fn)(void *)GetProcAddress(adv, "LsaQueryTrustedDomainInfo");
    query_td_name_fn pQueryName = (query_td_name_fn)(void *)GetProcAddress(adv, "LsaQueryTrustedDomainInfoByName");
    set_td_fn pSet = (set_td_fn)(void *)GetProcAddress(adv, "LsaSetInformationTrustedDomain");
    set_td_sid_fn pSetSid = (set_td_sid_fn)(void *)GetProcAddress(adv, "LsaSetTrustedDomainInformation");
    set_td_name_fn pSetName = (set_td_name_fn)(void *)GetProcAddress(adv, "LsaSetTrustedDomainInfoByName");
    enum_td_fn pEnum = (enum_td_fn)(void *)GetProcAddress(adv, "LsaEnumerateTrustedDomains");
    enum_td_fn pEnumEx = (enum_td_fn)(void *)GetProcAddress(adv, "LsaEnumerateTrustedDomainsEx");
    delete_td_fn pDeleteTd = (delete_td_fn)(void *)GetProcAddress(adv, "LsaDeleteTrustedDomain");
    delete_obj_fn pDelete = (delete_obj_fn)(void *)GetProcAddress(adv, "LsaDelete");
    CHECK(pOpenPolicy && pClose && pFree && pCreate && pCreateEx && pOpen && pOpenName);
    CHECK(pQuery && pQuerySid && pQueryName && pSet && pSetSid && pSetName);
    CHECK(pEnum && pEnumEx && pDeleteTd && pDelete);

    LSA_OBJECT_ATTRIBUTES attrs;
    memset(&attrs, 0, sizeof(attrs));
    attrs.Length = sizeof(attrs);

    LSA_HANDLE policy = NULL;
    CHECK((ULONG)pOpenPolicy(NULL, &attrs, POLICY_EXECUTE, &policy) == ST_SUCCESS && policy != NULL);

    /* Synthetic domain SID: S-1-5-21-77001-77002-77003 */
    static const BYTE domain_sid[24] = {
        1, 4, 0, 0, 0, 0, 0, 5,
        21, 0, 0, 0,
        0xC9, 0x2C, 0x01, 0x00,
        0xCA, 0x2C, 0x01, 0x00,
        0xCB, 0x2C, 0x01, 0x00
    };
    static const BYTE bad_sid[12] = { 2, 1, 0, 0, 0, 0, 0, 5, 1, 0, 0, 0 };

    WCHAR domain_name[] = L"GUESTTRUST.LOCAL";
    LSA_TRUST_INFORMATION trust_info;
    trust_info.Name.Length = (USHORT)(wcslen(domain_name) * sizeof(WCHAR));
    trust_info.Name.MaximumLength = (USHORT)(trust_info.Name.Length + sizeof(WCHAR));
    trust_info.Name.Buffer = domain_name;
    trust_info.Sid = (PSID)domain_sid;

    BYTE unaligned_info[sizeof(LSA_TRUST_INFORMATION) + 2];
    memset(unaligned_info, 0xA5, sizeof(unaligned_info));
    memcpy(unaligned_info + 1, &trust_info, sizeof(trust_info));

    BYTE unaligned_out[sizeof(LSA_HANDLE) + 2];
    memset(unaligned_out, 0x5A, sizeof(unaligned_out));

    /* Negative parameter, handle, access, and unaligned output checks. */
    CHECK((ULONG)pCreate(policy, (PLSA_TRUST_INFORMATION)(unaligned_info + 1), TRUSTED_ALL_ACCESS, NULL) == ST_INVALID_PARAMETER);

    write_ptr(unaligned_out + 1, (void *)(uintptr_t)0x1234);
    CHECK((ULONG)pCreate(policy, NULL, TRUSTED_ALL_ACCESS, (PLSA_HANDLE)(unaligned_out + 1)) == ST_INVALID_PARAMETER);
    CHECK(read_ptr(unaligned_out + 1) == NULL);
    CHECK(unaligned_out[0] == 0x5A && unaligned_out[sizeof(LSA_HANDLE) + 1] == 0x5A);

    write_ptr(unaligned_out + 1, (void *)(uintptr_t)0x1234);
    CHECK((ULONG)pCreate(NULL, (PLSA_TRUST_INFORMATION)(unaligned_info + 1), TRUSTED_ALL_ACCESS,
                         (PLSA_HANDLE)(unaligned_out + 1)) == ST_INVALID_HANDLE);
    CHECK(read_ptr(unaligned_out + 1) == NULL);

    /* Standard policy handle (POLICY_EXECUTE) lacks POLICY_TRUST_ADMIN. */
    write_ptr(unaligned_out + 1, (void *)(uintptr_t)0x1234);
    CHECK((ULONG)pCreate(policy, (PLSA_TRUST_INFORMATION)(unaligned_info + 1), TRUSTED_ALL_ACCESS,
                         (PLSA_HANDLE)(unaligned_out + 1)) == ST_ACCESS_DENIED);
    CHECK(read_ptr(unaligned_out + 1) == NULL);
    CHECK(unaligned_info[0] == 0xA5 && unaligned_info[sizeof(LSA_TRUST_INFORMATION) + 1] == 0xA5);

    /* LsaOpenTrustedDomain negative & lookup checks. */
    CHECK((ULONG)pOpen(policy, (PSID)domain_sid, TRUSTED_READ, NULL) == ST_INVALID_PARAMETER);
    CHECK((ULONG)pOpen(NULL, (PSID)domain_sid, TRUSTED_READ, (PLSA_HANDLE)(unaligned_out + 1)) == ST_INVALID_HANDLE);
    CHECK((ULONG)pOpen(policy, NULL, TRUSTED_READ, (PLSA_HANDLE)(unaligned_out + 1)) == ST_INVALID_PARAMETER);
    CHECK((ULONG)pOpen(policy, (PSID)bad_sid, TRUSTED_READ, (PLSA_HANDLE)(unaligned_out + 1)) == ST_INVALID_SID);

    write_ptr(unaligned_out + 1, (void *)(uintptr_t)0x5678);
    CHECK((ULONG)pOpen(policy, (PSID)domain_sid, TRUSTED_READ, (PLSA_HANDLE)(unaligned_out + 1)) == ST_OBJECT_NAME_NOT_FOUND);
    CHECK(read_ptr(unaligned_out + 1) == NULL);
    CHECK(unaligned_out[0] == 0x5A && unaligned_out[sizeof(LSA_HANDLE) + 1] == 0x5A);

    /* LsaQueryInfoTrustedDomain and LsaSetInformationTrustedDomain reject Policy & NULL handles. */
    CHECK((ULONG)pQuery(policy, TrustedDomainNameInformation, NULL) == ST_INVALID_PARAMETER);
    write_ptr(unaligned_out + 1, (void *)(uintptr_t)0x9ABC);
    CHECK((ULONG)pQuery(policy, TrustedDomainNameInformation, (PVOID *)(unaligned_out + 1)) == ST_INVALID_HANDLE);
    CHECK(read_ptr(unaligned_out + 1) == NULL);
    CHECK((ULONG)pQuery(NULL, TrustedDomainNameInformation, (PVOID *)(unaligned_out + 1)) == ST_INVALID_HANDLE);

    TRUSTED_POSIX_OFFSET_INFO posix = { 0x100000UL };
    CHECK((ULONG)pSet(policy, TrustedPosixOffsetInformation, NULL) == ST_INVALID_PARAMETER);
    CHECK((ULONG)pSet(policy, TrustedPosixOffsetInformation, &posix) == ST_INVALID_HANDLE);
    CHECK((ULONG)pSet(NULL, TrustedPosixOffsetInformation, &posix) == ST_INVALID_HANDLE);

    /* Cross-API enumeration, open/query/set by SID & Name, create-ex, and deletion negative checks. */
    BYTE unaligned_enum[4 + sizeof(PVOID) + 4 + 2];
    memset(unaligned_enum, 0x66, sizeof(unaligned_enum));
    ULONG zero = 0, sentinel_cnt = 99;
    memcpy(unaligned_enum + 1, &zero, 4);
    write_ptr(unaligned_enum + 5, (void *)(uintptr_t)0xBEEF);
    memcpy(unaligned_enum + 13, &sentinel_cnt, 4);
    CHECK((ULONG)pEnum(policy, (PLSA_ENUMERATION_HANDLE)(unaligned_enum + 1),
                       (PVOID *)(unaligned_enum + 5), 128, (PULONG)(unaligned_enum + 13)) == ST_NO_MORE_ENTRIES);
    CHECK(read_ptr(unaligned_enum + 5) == NULL);
    ULONG out_cnt = 99;
    memcpy(&out_cnt, unaligned_enum + 13, 4);
    CHECK(out_cnt == 0 && unaligned_enum[0] == 0x66 && unaligned_enum[17] == 0x66);
    CHECK((ULONG)pEnumEx(policy, (PLSA_ENUMERATION_HANDLE)(unaligned_enum + 1),
                         (PVOID *)(unaligned_enum + 5), 128, (PULONG)(unaligned_enum + 13)) == ST_NO_MORE_ENTRIES);

    CHECK((ULONG)pOpenName(policy, &trust_info.Name, TRUSTED_READ, (PLSA_HANDLE)(unaligned_out + 1)) == ST_OBJECT_NAME_NOT_FOUND);
    CHECK(read_ptr(unaligned_out + 1) == NULL);
    CHECK((ULONG)pQuerySid(policy, (PSID)domain_sid, TrustedDomainNameInformation, (PVOID *)(unaligned_out + 1)) == ST_OBJECT_NAME_NOT_FOUND);
    CHECK((ULONG)pQuerySid(policy, (PSID)domain_sid, TrustedPasswordInformation, (PVOID *)(unaligned_out + 1)) == ST_ACCESS_DENIED);
    CHECK((ULONG)pQueryName(policy, &trust_info.Name, TrustedDomainInformationEx, (PVOID *)(unaligned_out + 1)) == ST_OBJECT_NAME_NOT_FOUND);
    CHECK((ULONG)pQueryName(policy, &trust_info.Name, TrustedDomainAuthInformation, (PVOID *)(unaligned_out + 1)) == ST_ACCESS_DENIED);
    CHECK((ULONG)pQueryName(policy, &trust_info.Name, TrustedControllersInformation, (PVOID *)(unaligned_out + 1)) == ST_INVALID_INFO_CLASS);

    CHECK((ULONG)pSetSid(policy, (PSID)domain_sid, TrustedPosixOffsetInformation, &posix) == ST_ACCESS_DENIED);
    CHECK((ULONG)pSetName(policy, &trust_info.Name, TrustedPosixOffsetInformation, &posix) == ST_ACCESS_DENIED);
    CHECK((ULONG)pDeleteTd(policy, (PSID)domain_sid) == ST_ACCESS_DENIED);
    CHECK((ULONG)pDelete(policy) == ST_INVALID_PARAMETER);

    TRUSTED_DOMAIN_INFORMATION_EX ex_info;
    memset(&ex_info, 0, sizeof(ex_info));
    ex_info.Name = trust_info.Name;
    ex_info.FlatName = trust_info.Name;
    ex_info.Sid = (PSID)domain_sid;
    ex_info.TrustDirection = TRUST_DIRECTION_BIDIRECTIONAL;
    ex_info.TrustType = TRUST_TYPE_UPLEVEL;
    TRUSTED_DOMAIN_AUTH_INFORMATION empty_auth;
    memset(&empty_auth, 0, sizeof(empty_auth));
    write_ptr(unaligned_out + 1, (void *)(uintptr_t)0xCAFE);
    CHECK((ULONG)pCreateEx(policy, &ex_info, &empty_auth, TRUSTED_ALL_ACCESS,
                           (PLSA_HANDLE)(unaligned_out + 1)) == ST_ACCESS_DENIED);
    CHECK(read_ptr(unaligned_out + 1) == NULL);

    /* If elevated policy access is granted, verify full cross-API create/enum/open/query/set/delete lifecycle. */
    LSA_HANDLE admin_policy = NULL;
    ULONG admin_rc = (ULONG)pOpenPolicy(NULL, &attrs, POLICY_ALL_ACCESS, &admin_policy);
    CHECK(admin_rc == ST_ACCESS_DENIED || admin_rc == ST_SUCCESS);
    if (admin_rc == ST_SUCCESS) {
        CHECK(admin_policy != NULL);
        LSA_HANDLE tdo = NULL;
        CHECK((ULONG)pCreate(admin_policy, (PLSA_TRUST_INFORMATION)(unaligned_info + 1),
                             TRUSTED_ALL_ACCESS, &tdo) == ST_SUCCESS && tdo != NULL);
        LSA_HANDLE dup = (LSA_HANDLE)(uintptr_t)1;
        CHECK((ULONG)pCreate(admin_policy, &trust_info, TRUSTED_READ, &dup) == ST_OBJECT_NAME_COLLISION && dup == NULL);

        PVOID buf = NULL;
        CHECK((ULONG)pQuery(tdo, TrustedDomainNameInformation, &buf) == ST_SUCCESS && buf != NULL);
        TRUSTED_DOMAIN_NAME_INFO *ni = (TRUSTED_DOMAIN_NAME_INFO *)buf;
        CHECK(ni->Name.Length == trust_info.Name.Length && !memcmp(ni->Name.Buffer, domain_name, trust_info.Name.Length + 2));
        CHECK((ULONG)pFree(buf) == ST_SUCCESS);

        CHECK((ULONG)pSet(tdo, TrustedPosixOffsetInformation, &posix) == ST_SUCCESS);
        CHECK((ULONG)pQuerySid(policy, (PSID)domain_sid, TrustedPosixOffsetInformation, &buf) == ST_SUCCESS && buf != NULL);
        CHECK(((TRUSTED_POSIX_OFFSET_INFO *)buf)->Offset == 0x100000UL);
        CHECK((ULONG)pFree(buf) == ST_SUCCESS);

        TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES enc = { 0x1CUL };
        CHECK((ULONG)pSetName(admin_policy, &trust_info.Name, TrustedDomainSupportedEncryptionTypes, &enc) == ST_SUCCESS);
        CHECK((ULONG)pQueryName(policy, &trust_info.Name, TrustedDomainSupportedEncryptionTypes, &buf) == ST_SUCCESS && buf != NULL);
        CHECK(((TRUSTED_DOMAIN_SUPPORTED_ENCRYPTION_TYPES *)buf)->SupportedEncryptionTypes == 0x1CUL);
        CHECK((ULONG)pFree(buf) == ST_SUCCESS);

        /* Enumerate created record through both LsaEnumerateTrustedDomains and LsaEnumerateTrustedDomainsEx. */
        ULONG cur = 0, cnt = 0;
        CHECK((ULONG)pEnum(policy, &cur, &buf, 4096, &cnt) == ST_SUCCESS && cnt == 1 && buf != NULL);
        CHECK(((PLSA_TRUST_INFORMATION)buf)->Name.Length == trust_info.Name.Length);
        CHECK((ULONG)pFree(buf) == ST_SUCCESS);
        cur = 0;
        CHECK((ULONG)pEnumEx(policy, &cur, &buf, 4096, &cnt) == ST_SUCCESS && cnt == 1 && buf != NULL);
        CHECK(((PTRUSTED_DOMAIN_INFORMATION_EX)buf)->Name.Length == trust_info.Name.Length);
        CHECK((ULONG)pFree(buf) == ST_SUCCESS);

        CHECK((ULONG)pQuery(tdo, TrustedControllersInformation, &buf) == ST_INVALID_INFO_CLASS && buf == NULL);
        CHECK((ULONG)pSet(tdo, TrustedDomainNameInformation, &trust_info) == ST_INVALID_PARAMETER);

        LSA_HANDLE opened = NULL;
        CHECK((ULONG)pOpenName(policy, &trust_info.Name, TRUSTED_READ, &opened) == ST_SUCCESS && opened != NULL);
        CHECK((ULONG)pQuery(opened, TrustedPosixOffsetInformation, &buf) == ST_ACCESS_DENIED && buf == NULL);
        CHECK((ULONG)pDelete(opened) == ST_ACCESS_DENIED);
        CHECK((ULONG)pQuery(opened, TrustedDomainNameInformation, &buf) == ST_SUCCESS && buf != NULL);
        CHECK((ULONG)pFree(buf) == ST_SUCCESS);

        /* LsaDelete on handle with DELETE removes the record and closes the handle. */
        CHECK((ULONG)pDelete(tdo) == ST_SUCCESS);
        CHECK((ULONG)pClose(tdo) == ST_INVALID_HANDLE);
        CHECK((ULONG)pQuery(opened, TrustedDomainNameInformation, &buf) == ST_OBJECT_NAME_NOT_FOUND);
        CHECK((ULONG)pClose(opened) == ST_SUCCESS);
        CHECK((ULONG)pDeleteTd(admin_policy, (PSID)domain_sid) == ST_OBJECT_NAME_NOT_FOUND);

        /* Re-create via LsaCreateTrustedDomainEx and delete via LsaDeleteTrustedDomain. */
        CHECK((ULONG)pCreateEx(admin_policy, &ex_info, &empty_auth, TRUSTED_ALL_ACCESS, &tdo) == ST_SUCCESS && tdo != NULL);
        CHECK((ULONG)pDeleteTd(admin_policy, (PSID)domain_sid) == ST_SUCCESS);
        CHECK((ULONG)pClose(tdo) == ST_SUCCESS);
        CHECK((ULONG)pClose(admin_policy) == ST_SUCCESS);
    } else {
        CHECK(admin_policy == NULL);
    }

    /* Closed policy handle is rejected by create and open. */
    CHECK((ULONG)pClose(policy) == ST_SUCCESS);
    CHECK((ULONG)pCreate(policy, &trust_info, TRUSTED_ALL_ACCESS, (PLSA_HANDLE)(unaligned_out + 1)) == ST_INVALID_HANDLE);
    CHECK((ULONG)pOpen(policy, (PSID)domain_sid, TRUSTED_READ, (PLSA_HANDLE)(unaligned_out + 1)) == ST_INVALID_HANDLE);

    puts("PASS zero_lsatrust");
    return 0;
}
