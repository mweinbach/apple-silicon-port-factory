// Verified Win64 dynamic guest test for sechost.dll!LsaLookupUserAccountType:
//   NTSTATUS WINAPI LsaLookupUserAccountType(PSID Sid /*opt*/, ULONG *AccountType)
//
// Binary references:
//   - sechost.dll 10.0.26100.863 (ImageBase 0x180000000):
//     * LsaLookupUserAccountType (RVA 0x24130): unconditionally zeroes *AccountType
//       first (andl $0, (%rdx)), resolves NULL Sid via _GetUserSid (RVA 0x25af8:
//       NtOpenThreadToken(-2, TOKEN_QUERY, TRUE) -> fallback on STATUS_NO_TOKEN
//       (0xC000007C) to NtOpenProcessToken(-1, TOKEN_QUERY) -> NtQueryInformationToken
//       (TokenUser, 0x58) -> RtlLengthSid/memcpy into 0x44-byte buffer), then invokes
//       LSA RPC proc 6 without modifying Win32 LastError.
//   - lsasrv.dll 10.0.19041.84 (ImageBase 0x180000000):
//     * LsapLookupUserAccountType (RVA 0x1c5e0, cold 0x8a030..0x8a2bc):
//       1. Zeroes *AccountType; rejects NULL Sid with STATUS_INVALID_PARAMETER.
//       2. LsapIsDomainUser (RVA 0x1c900): Authority == {0,0,0,0,0,5}, SubCount > 1,
//          Sub[0] == 21; on standalone workstation (NegProductType != 2) excludes
//          RtlEqualPrefixSid(LsapAccountDomainMemberSid /*subCount=domain+1*/, Sid)
//          and exact RtlEqualSid(LsapDefAppsSid, Sid)
//          (S-1-5-21-2702878673-795188819-444038987-2781). Matches -> 3
//          (ActiveDirectoryUserAccountType, since LsapPrimaryDomainSid is NULL).
//       3. LsapSidBelongsToDomain (RVA 0x1c81c): Authority equal, domain.SubCount <=
//          Sid.SubCount, first domain.SubCount subauthorities equal. Matches against
//          BUILTIN (S-1-5-32) or local AccountDomain -> 1 (LocalUserAccountType).
//       4. Authority == {0,0,0,0,0,12} -> 5 (AADUserAccountType).
//       5. LsapSidBelongsToIdProv (RVA 0x3440): validates RtlValidSid (else
//          STATUS_INVALID_PARAMETER); with no registered IdProv returns 0 ->
//          *AccountType remains 0 (UnknownUserAccountType).
//
// Standalone guest coverage: positive & negative classification, effective token
// resolution and impersonation (SecurityImpersonation, SecurityIdentification,
// ImpersonateAnonymousToken, SecurityAnonymous), unaligned buffers with canaries,
// LastError preservation, malformed SIDs, and 0x4000-stride guard pages.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define Z_STATUS_SUCCESS             ((LONG)0x00000000L)
#define Z_STATUS_ACCESS_VIOLATION    ((LONG)0xC0000005L)
#define Z_STATUS_INVALID_PARAMETER   ((LONG)0xC000000DL)
#define Z_STATUS_INVALID_SID         ((LONG)0xC0000078L)
#define Z_STATUS_CANT_OPEN_ANONYMOUS ((LONG)0xC00000A6L)

#define Z_ACCT_UNKNOWN               0u
#define Z_ACCT_LOCAL                 1u
#define Z_ACCT_PRIMARY_DOMAIN        2u
#define Z_ACCT_EXTERNAL_DOMAIN       3u
#define Z_ACCT_LOCAL_CONNECTED       4u
#define Z_ACCT_AAD                   5u
#define Z_ACCT_INTERNET              6u

#define Z_POLICY_VIEW_LOCAL_INFO     0x00000001u
#define Z_ACCOUNT_DOMAIN_CLASS       5u
#define Z_TOKEN_QUERY                0x0008u
#define Z_TOKEN_USER_CLASS           1u
#define Z_SEC_ANONYMOUS              0u
#define Z_SEC_IDENTIFICATION         1u
#define Z_SEC_IMPERSONATION          2u
#define Z_PAGE_STRIDE                0x4000u

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    DWORD Pad;
    WCHAR *Buffer;
} Z_LSA_UNICODE_STRING;

typedef struct {
    ULONG Length;
    DWORD Pad0;
    HANDLE RootDirectory;
    void *ObjectName;
    ULONG Attributes;
    DWORD Pad1;
    void *SecurityDescriptor;
    void *SecurityQualityOfService;
} Z_LSA_OBJECT_ATTRIBUTES;

typedef struct {
    Z_LSA_UNICODE_STRING DomainName;
    void *DomainSid;
} Z_POLICY_ACCOUNT_DOMAIN_INFO;

typedef struct {
    void *Sid;
    DWORD Attributes;
    DWORD Pad;
} Z_TOKEN_USER;

_Static_assert(sizeof(Z_LSA_UNICODE_STRING) == 16, "LSA_UNICODE_STRING size");
_Static_assert(sizeof(Z_LSA_OBJECT_ATTRIBUTES) == 48, "LSA_OBJECT_ATTRIBUTES size");
_Static_assert(sizeof(Z_POLICY_ACCOUNT_DOMAIN_INFO) == 24, "POLICY_ACCOUNT_DOMAIN_INFO size");
_Static_assert(offsetof(Z_POLICY_ACCOUNT_DOMAIN_INFO, DomainSid) == 16, "DomainSid offset");
_Static_assert(sizeof(Z_TOKEN_USER) == 16, "TOKEN_USER size");

typedef LONG (WINAPI *PFN_LsaLookupUserAccountType)(const void *, ULONG *);
typedef LONG (WINAPI *PFN_LsaLookupOpenLocalPolicy)(
    const Z_LSA_OBJECT_ATTRIBUTES *, ULONG, HANDLE *);
typedef LONG (WINAPI *PFN_LsaLookupGetDomainInfo)(HANDLE, ULONG, void **);
typedef LONG (WINAPI *PFN_LsaLookupFreeMemory)(void *);
typedef LONG (WINAPI *PFN_LsaLookupClose)(HANDLE);

typedef BOOL (WINAPI *PFN_OpenProcessToken)(HANDLE, DWORD, PHANDLE);
typedef BOOL (WINAPI *PFN_GetTokenInformation)(HANDLE, DWORD, LPVOID, DWORD, LPDWORD);
typedef BOOL (WINAPI *PFN_ImpersonateSelf)(DWORD);
typedef BOOL (WINAPI *PFN_ImpersonateAnonymousToken)(HANDLE);
typedef BOOL (WINAPI *PFN_RevertToSelf)(void);
typedef BOOL (WINAPI *PFN_IsValidSid)(const void *);
typedef DWORD (WINAPI *PFN_GetLengthSid)(const void *);
typedef BOOL (WINAPI *PFN_EqualSid)(const void *, const void *);

static size_t build_sid_auth(
    BYTE *buf,
    const BYTE auth[6],
    const uint32_t *subs,
    uint8_t sub_count
) {
    buf[0] = 1u;
    buf[1] = sub_count;
    memcpy(buf + 2u, auth, 6u);
    for (uint8_t i = 0u; i < sub_count; ++i) {
        memcpy(buf + 8u + (size_t)i * 4u, &subs[i], 4u);
    }
    return 8u + (size_t)sub_count * 4u;
}

static size_t build_sid(
    BYTE *buf,
    uint8_t auth_lo,
    const uint32_t *subs,
    uint8_t sub_count
) {
    BYTE auth[6] = { 0u, 0u, 0u, 0u, 0u, auth_lo };
    return build_sid_auth(buf, auth, subs, sub_count);
}

static int is_bad_out_status(LONG st) {
    return st == Z_STATUS_ACCESS_VIOLATION || st == Z_STATUS_INVALID_PARAMETER;
}

static int is_bad_sid_status(LONG st) {
    return st == Z_STATUS_INVALID_PARAMETER || st == Z_STATUS_INVALID_SID;
}

static int is_bad_sid_mem_status(LONG st) {
    return st == Z_STATUS_ACCESS_VIOLATION ||
           st == Z_STATUS_INVALID_PARAMETER ||
           st == Z_STATUS_INVALID_SID;
}

static ULONG rd_u32(const BYTE *p) {
    ULONG v = 0u;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u32(BYTE *p, ULONG v) {
    memcpy(p, &v, sizeof(v));
}

static int expect_account_type(
    PFN_LsaLookupUserAccountType fn,
    const void *sid,
    ULONG expected,
    DWORD err_tag
) {
    ULONG out = 0xDEADBEEFu;
    SetLastError(err_tag);
    LONG st = fn(sid, &out);
    return st == Z_STATUS_SUCCESS && out == expected && GetLastError() == err_tag;
}

static int expect_unaligned_account_type(
    PFN_LsaLookupUserAccountType fn,
    const BYTE *sid,
    size_t sid_len,
    ULONG expected,
    DWORD err_tag
) {
    BYTE sid_raw[72];
    BYTE out_raw[6];
    memset(sid_raw, 0x5Au, sizeof(sid_raw));
    memset(out_raw, 0xA5u, sizeof(out_raw));

    const void *sid_arg = NULL;
    if (sid != NULL) {
        if (sid_len + 2u > sizeof(sid_raw)) {
            return 0;
        }
        memcpy(sid_raw + 1u, sid, sid_len);
        sid_arg = sid_raw + 1u;
    }
    wr_u32(out_raw + 1u, 0xDEADBEEFu);

    SetLastError(err_tag);
    LONG st = fn(sid_arg, (ULONG *)(void *)(out_raw + 1u));
    if (st != Z_STATUS_SUCCESS || GetLastError() != err_tag) {
        return 0;
    }
    if (rd_u32(out_raw + 1u) != expected) {
        return 0;
    }
    if (out_raw[0] != 0xA5u || out_raw[5] != 0xA5u) {
        return 0;
    }
    if (sid != NULL) {
        if (sid_raw[0] != 0x5Au || sid_raw[1u + sid_len] != 0x5Au) {
            return 0;
        }
        if (memcmp(sid_raw + 1u, sid, sid_len) != 0) {
            return 0;
        }
    }
    return 1;
}

int main(void) {
    HMODULE sechost = LoadLibraryW(L"sechost.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    CHECK(sechost != NULL && advapi != NULL);

    PFN_LsaLookupUserAccountType pLookupType =
        (PFN_LsaLookupUserAccountType)(void *)GetProcAddress(sechost, "LsaLookupUserAccountType");
    PFN_LsaLookupOpenLocalPolicy pOpenLocalPolicy =
        (PFN_LsaLookupOpenLocalPolicy)(void *)GetProcAddress(sechost, "LsaLookupOpenLocalPolicy");
    PFN_LsaLookupGetDomainInfo pGetDomainInfo =
        (PFN_LsaLookupGetDomainInfo)(void *)GetProcAddress(sechost, "LsaLookupGetDomainInfo");
    PFN_LsaLookupFreeMemory pLsaFree =
        (PFN_LsaLookupFreeMemory)(void *)GetProcAddress(sechost, "LsaLookupFreeMemory");
    PFN_LsaLookupClose pLsaClose =
        (PFN_LsaLookupClose)(void *)GetProcAddress(sechost, "LsaLookupClose");
    CHECK(pLookupType != NULL && pOpenLocalPolicy != NULL && pGetDomainInfo != NULL &&
          pLsaFree != NULL && pLsaClose != NULL);

    PFN_OpenProcessToken pOpenProcessToken =
        (PFN_OpenProcessToken)(void *)GetProcAddress(advapi, "OpenProcessToken");
    PFN_GetTokenInformation pGetTokenInformation =
        (PFN_GetTokenInformation)(void *)GetProcAddress(advapi, "GetTokenInformation");
    PFN_ImpersonateSelf pImpersonateSelf =
        (PFN_ImpersonateSelf)(void *)GetProcAddress(advapi, "ImpersonateSelf");
    PFN_ImpersonateAnonymousToken pImpersonateAnonymous =
        (PFN_ImpersonateAnonymousToken)(void *)GetProcAddress(advapi, "ImpersonateAnonymousToken");
    PFN_RevertToSelf pRevertToSelf =
        (PFN_RevertToSelf)(void *)GetProcAddress(advapi, "RevertToSelf");
    PFN_IsValidSid pIsValidSid =
        (PFN_IsValidSid)(void *)GetProcAddress(advapi, "IsValidSid");
    PFN_GetLengthSid pGetLengthSid =
        (PFN_GetLengthSid)(void *)GetProcAddress(advapi, "GetLengthSid");
    PFN_EqualSid pEqualSid =
        (PFN_EqualSid)(void *)GetProcAddress(advapi, "EqualSid");
    CHECK(pOpenProcessToken != NULL && pGetTokenInformation != NULL &&
          pImpersonateSelf != NULL && pImpersonateAnonymous != NULL &&
          pRevertToSelf != NULL && pIsValidSid != NULL &&
          pGetLengthSid != NULL && pEqualSid != NULL);

    // Prepare canonical SIDs used across positive/negative/impersonation/guard checks.
    BYTE sid_guest_user[12];
    const uint32_t sub_1000[1] = { 1000u };
    size_t len_guest_user = build_sid(sid_guest_user, 5u, sub_1000, 1u);

    BYTE sid_builtin[12];
    const uint32_t sub_builtin[1] = { 32u };
    size_t len_builtin = build_sid(sid_builtin, 5u, sub_builtin, 1u);

    BYTE sid_admins[16];
    const uint32_t sub_admins[2] = { 32u, 544u };
    size_t len_admins = build_sid(sid_admins, 5u, sub_admins, 2u);

    BYTE sid_users[16];
    const uint32_t sub_users[2] = { 32u, 545u };
    size_t len_users = build_sid(sid_users, 5u, sub_users, 2u);

    BYTE sid_guests[16];
    const uint32_t sub_guests[2] = { 32u, 546u };
    size_t len_guests = build_sid(sid_guests, 5u, sub_guests, 2u);

    BYTE sid_builtin_nested[20];
    const uint32_t sub_builtin_nested[3] = { 32u, 544u, 1u };
    size_t len_builtin_nested = build_sid(sid_builtin_nested, 5u, sub_builtin_nested, 3u);

    BYTE sid_defapps[28];
    const uint32_t sub_defapps[5] = { 21u, 2702878673u, 795188819u, 444038987u, 2781u };
    size_t len_defapps = build_sid(sid_defapps, 5u, sub_defapps, 5u);

    BYTE sid_defapps_sibling[28];
    const uint32_t sub_defapps_sib[5] = { 21u, 2702878673u, 795188819u, 444038987u, 2782u };
    size_t len_defapps_sib = build_sid(sid_defapps_sibling, 5u, sub_defapps_sib, 5u);

    BYTE sid_ext_dom[28];
    const uint32_t sub_ext_dom[5] = { 21u, 1111u, 2222u, 3333u, 1001u };
    size_t len_ext_dom = build_sid(sid_ext_dom, 5u, sub_ext_dom, 5u);

    BYTE sid_ext_short[16];
    const uint32_t sub_ext_short[2] = { 21u, 1000u };
    size_t len_ext_short = build_sid(sid_ext_short, 5u, sub_ext_short, 2u);

    BYTE sid_nt21_bare[12];
    const uint32_t sub_nt21_bare[1] = { 21u };
    (void)build_sid(sid_nt21_bare, 5u, sub_nt21_bare, 1u);

    BYTE sid_ext_max15[68];
    const uint32_t sub_ext_max15[15] = {
        21u, 11u, 22u, 33u, 44u, 55u, 66u, 77u,
        88u, 99u, 110u, 121u, 132u, 143u, 154u
    };
    size_t len_ext_max15 = build_sid(sid_ext_max15, 5u, sub_ext_max15, 15u);

    BYTE sid_aad_full[28];
    const uint32_t sub_aad_full[5] = { 1u, 100u, 200u, 300u, 400u };
    size_t len_aad_full = build_sid(sid_aad_full, 12u, sub_aad_full, 5u);

    BYTE sid_aad_short[16];
    const uint32_t sub_aad_short[2] = { 1u, 42u };
    size_t len_aad_short = build_sid(sid_aad_short, 12u, sub_aad_short, 2u);

    BYTE sid_aad_zero[8];
    size_t len_aad_zero = build_sid(sid_aad_zero, 12u, NULL, 0u);

    // 1. NULL Sid uses effective guest token (_GetUserSid RVA 0x25af8),
    //    normally S-1-5-1000 -> UnknownUserAccountType (0).
    HANDLE proc_tok = NULL;
    CHECK(pOpenProcessToken(GetCurrentProcess(), Z_TOKEN_QUERY, &proc_tok) != FALSE);
    BYTE tok_buf[128];
    DWORD tok_len = 0u;
    CHECK(pGetTokenInformation(proc_tok, Z_TOKEN_USER_CLASS, tok_buf, sizeof(tok_buf), &tok_len) != FALSE);
    CHECK(tok_len >= sizeof(Z_TOKEN_USER));
    Z_TOKEN_USER tok_user;
    memcpy(&tok_user, tok_buf, sizeof(tok_user));
    CHECK(tok_user.Sid != NULL && pIsValidSid(tok_user.Sid) != FALSE);
    CHECK(pEqualSid(tok_user.Sid, sid_guest_user) != FALSE);
    CHECK(CloseHandle(proc_tok) != FALSE);

    CHECK(expect_account_type(pLookupType, NULL, Z_ACCT_UNKNOWN, 0x54300001u));
    CHECK(expect_account_type(pLookupType, tok_user.Sid, Z_ACCT_UNKNOWN, 0x54300002u));
    CHECK(expect_unaligned_account_type(pLookupType, NULL, 0u, Z_ACCT_UNKNOWN, 0x54300003u));
    CHECK(expect_unaligned_account_type(
        pLookupType, sid_guest_user, len_guest_user, Z_ACCT_UNKNOWN, 0x54300004u));

    // Impersonation: SecurityImpersonation and SecurityIdentification both succeed
    // because _GetUserSid calls NtOpenThreadToken(-2, TOKEN_QUERY, OpenAsSelf=TRUE).
    CHECK(pImpersonateSelf(Z_SEC_IMPERSONATION) != FALSE);
    CHECK(expect_account_type(pLookupType, NULL, Z_ACCT_UNKNOWN, 0x54300005u));
    CHECK(pRevertToSelf() != FALSE);

    CHECK(pImpersonateSelf(Z_SEC_IDENTIFICATION) != FALSE);
    CHECK(expect_account_type(pLookupType, NULL, Z_ACCT_UNKNOWN, 0x54300006u));
    CHECK(pRevertToSelf() != FALSE);

    // ImpersonateAnonymousToken causes NtOpenThreadToken to fail with
    // STATUS_CANT_OPEN_ANONYMOUS (not STATUS_NO_TOKEN, so no process fallback).
    // *out must still be zeroed first, and explicit non-NULL SIDs bypass _GetUserSid.
    CHECK(pImpersonateAnonymous(GetCurrentThread()) != FALSE);
    {
        ULONG out = 0xDEADBEEFu;
        SetLastError(0x54300007u);
        LONG st = pLookupType(NULL, &out);
        CHECK(st == Z_STATUS_CANT_OPEN_ANONYMOUS);
        CHECK(out == 0u);
        CHECK(GetLastError() == 0x54300007u);
    }
    CHECK(expect_account_type(pLookupType, sid_admins, Z_ACCT_LOCAL, 0x54300008u));
    CHECK(expect_account_type(pLookupType, sid_aad_short, Z_ACCT_AAD, 0x54300009u));
    CHECK(pRevertToSelf() != FALSE);

    // SecurityAnonymous impersonation level also fails NtOpenThreadToken with
    // STATUS_CANT_OPEN_ANONYMOUS while zeroing *out first.
    CHECK(pImpersonateSelf(Z_SEC_ANONYMOUS) != FALSE);
    {
        ULONG out = 0xCAFEBABEu;
        SetLastError(0x5430000Au);
        LONG st = pLookupType(NULL, &out);
        CHECK(st == Z_STATUS_CANT_OPEN_ANONYMOUS);
        CHECK(out == 0u);
        CHECK(GetLastError() == 0x5430000Au);
    }
    CHECK(expect_account_type(pLookupType, sid_admins, Z_ACCT_LOCAL, 0x5430000Bu));
    CHECK(pRevertToSelf() != FALSE);
    CHECK(expect_account_type(pLookupType, NULL, Z_ACCT_UNKNOWN, 0x5430000Cu));

    // 2. Query standalone guest local account domain SID dynamically and test
    //    local account domain children and BUILTIN SIDs -> LocalUserAccountType (1).
    Z_LSA_OBJECT_ATTRIBUTES oa;
    memset(&oa, 0, sizeof(oa));
    oa.Length = (ULONG)sizeof(oa);
    HANDLE lsa_policy = NULL;
    CHECK(pOpenLocalPolicy(&oa, Z_POLICY_VIEW_LOCAL_INFO, &lsa_policy) == Z_STATUS_SUCCESS);
    CHECK(lsa_policy != NULL);

    void *dom_raw = NULL;
    CHECK(pGetDomainInfo(lsa_policy, Z_ACCOUNT_DOMAIN_CLASS, &dom_raw) == Z_STATUS_SUCCESS);
    CHECK(dom_raw != NULL);
    Z_POLICY_ACCOUNT_DOMAIN_INFO dom_info;
    memcpy(&dom_info, dom_raw, sizeof(dom_info));
    CHECK(dom_info.DomainSid != NULL && pIsValidSid(dom_info.DomainSid) != FALSE);

    DWORD dom_len = pGetLengthSid(dom_info.DomainSid);
    CHECK(dom_len >= 12u && dom_len <= 60u);
    BYTE local_dom[68];
    memcpy(local_dom, dom_info.DomainSid, dom_len);
    uint8_t dom_subs = local_dom[1];
    CHECK(dom_subs >= 1u && dom_subs <= 13u);
    CHECK(dom_len == (DWORD)(8u + (size_t)dom_subs * 4u));

    // Build local account domain child SIDs (<local_domain>-RID, subCount = dom_subs + 1).
    const uint32_t local_rids[] = { 500u, 501u, 1001u, 0xFFFFFFFFu };
    BYTE local_child[68];
    size_t len_local_child = dom_len + 4u;
    for (size_t i = 0u; i < sizeof(local_rids) / sizeof(local_rids[0]); ++i) {
        memcpy(local_child, local_dom, dom_len);
        local_child[1] = (uint8_t)(dom_subs + 1u);
        memcpy(local_child + dom_len, &local_rids[i], 4u);
        CHECK(expect_account_type(pLookupType, local_child, Z_ACCT_LOCAL, 0x54300010u + (DWORD)i));
    }
    // Keep <local_domain>-1001 in local_child for unaligned and guard-page checks.
    memcpy(local_child, local_dom, dom_len);
    local_child[1] = (uint8_t)(dom_subs + 1u);
    wr_u32(local_child + dom_len, 1001u);
    CHECK(expect_unaligned_account_type(
        pLookupType, local_child, len_local_child, Z_ACCT_LOCAL, 0x54300018u));

    // Sibling domain differing only in last domain subauthority -> external NT 21 (3).
    BYTE near_local_child[68];
    memcpy(near_local_child, local_child, len_local_child);
    ULONG tweaked = rd_u32(near_local_child + dom_len - 4u) ^ 1u;
    wr_u32(near_local_child + dom_len - 4u, tweaked);
    CHECK(expect_account_type(pLookupType, near_local_child, Z_ACCT_EXTERNAL_DOMAIN, 0x54300019u));

    // Per lsasrv.dll LsapIsDomainUser (RVA 0x1c900), RtlEqualPrefixSid compares against
    // LsapAccountDomainMemberSid (subCount = dom_subs + 1), which requires equal subCount:
    // bare local account domain (dom_subs) and grand-child (dom_subs + 2) classify as 3.
    CHECK(expect_account_type(pLookupType, local_dom, Z_ACCT_EXTERNAL_DOMAIN, 0x5430001Au));
    BYTE local_grandchild[68];
    memcpy(local_grandchild, local_child, len_local_child);
    local_grandchild[1] = (uint8_t)(dom_subs + 2u);
    wr_u32(local_grandchild + len_local_child, 1u);
    CHECK(expect_account_type(pLookupType, local_grandchild, Z_ACCT_EXTERNAL_DOMAIN, 0x5430001Bu));

    CHECK(pLsaFree(dom_raw) == Z_STATUS_SUCCESS);
    CHECK(pLsaClose(lsa_policy) == Z_STATUS_SUCCESS);

    // BUILTIN (S-1-5-32) and BUILTIN child SIDs -> LocalUserAccountType (1).
    CHECK(expect_account_type(pLookupType, sid_admins, Z_ACCT_LOCAL, 0x54300020u));
    CHECK(expect_account_type(pLookupType, sid_users, Z_ACCT_LOCAL, 0x54300021u));
    CHECK(expect_account_type(pLookupType, sid_guests, Z_ACCT_LOCAL, 0x54300022u));
    CHECK(expect_account_type(pLookupType, sid_builtin, Z_ACCT_LOCAL, 0x54300023u));
    CHECK(expect_account_type(pLookupType, sid_builtin_nested, Z_ACCT_LOCAL, 0x54300024u));
    CHECK(expect_unaligned_account_type(
        pLookupType, sid_admins, len_admins, Z_ACCT_LOCAL, 0x54300025u));
    CHECK(expect_unaligned_account_type(
        pLookupType, sid_users, len_users, Z_ACCT_LOCAL, 0x54300026u));
    CHECK(expect_unaligned_account_type(
        pLookupType, sid_guests, len_guests, Z_ACCT_LOCAL, 0x54300027u));
    CHECK(expect_unaligned_account_type(
        pLookupType, sid_builtin_nested, len_builtin_nested, Z_ACCT_LOCAL, 0x54300028u));

    // 3. External NT 21 domain -> 3, excluding exact DefApps SID -> 0, and bare S-1-5-21 -> 0.
    CHECK(expect_account_type(pLookupType, sid_ext_dom, Z_ACCT_EXTERNAL_DOMAIN, 0x54300030u));
    CHECK(expect_account_type(pLookupType, sid_ext_short, Z_ACCT_EXTERNAL_DOMAIN, 0x54300031u));
    CHECK(expect_account_type(pLookupType, sid_ext_max15, Z_ACCT_EXTERNAL_DOMAIN, 0x54300032u));
    CHECK(expect_account_type(pLookupType, sid_defapps, Z_ACCT_UNKNOWN, 0x54300033u));
    CHECK(expect_account_type(pLookupType, sid_defapps_sibling, Z_ACCT_EXTERNAL_DOMAIN, 0x54300034u));
    CHECK(expect_account_type(pLookupType, sid_nt21_bare, Z_ACCT_UNKNOWN, 0x54300035u));
    CHECK(expect_unaligned_account_type(
        pLookupType, sid_ext_dom, len_ext_dom, Z_ACCT_EXTERNAL_DOMAIN, 0x54300036u));
    CHECK(expect_unaligned_account_type(
        pLookupType, sid_ext_short, len_ext_short, Z_ACCT_EXTERNAL_DOMAIN, 0x54300037u));
    CHECK(expect_unaligned_account_type(
        pLookupType, sid_defapps, len_defapps, Z_ACCT_UNKNOWN, 0x54300038u));
    CHECK(expect_unaligned_account_type(
        pLookupType, sid_defapps_sibling, len_defapps_sib, Z_ACCT_EXTERNAL_DOMAIN, 0x54300039u));

    // 4. Authority 12 ({0,0,0,0,0,12}) -> AADUserAccountType (5).
    CHECK(expect_account_type(pLookupType, sid_aad_full, Z_ACCT_AAD, 0x54300040u));
    CHECK(expect_account_type(pLookupType, sid_aad_short, Z_ACCT_AAD, 0x54300041u));
    CHECK(expect_account_type(pLookupType, sid_aad_zero, Z_ACCT_AAD, 0x54300042u));
    CHECK(expect_unaligned_account_type(
        pLookupType, sid_aad_full, len_aad_full, Z_ACCT_AAD, 0x54300043u));
    CHECK(expect_unaligned_account_type(
        pLookupType, sid_aad_short, len_aad_short, Z_ACCT_AAD, 0x54300044u));
    CHECK(expect_unaligned_account_type(
        pLookupType, sid_aad_zero, len_aad_zero, Z_ACCT_AAD, 0x54300045u));

    // 5. Other valid SIDs -> UnknownUserAccountType (0), including non-zero high authority bytes.
    BYTE sid_tmp[68];
    const uint32_t sub_0[1] = { 0u };
    const uint32_t sub_7[1] = { 7u };
    const uint32_t sub_11[1] = { 11u };
    const uint32_t sub_18[1] = { 18u };
    const uint32_t sub_19[1] = { 19u };
    const uint32_t sub_20[1] = { 20u };
    const uint32_t sub_msa[6] = { 96u, 3623454863u, 58364u, 18864u, 2661722203u, 1597581903u };
    const uint32_t sub_appc[2] = { 2u, 1u };
    const uint32_t sub_ml[1] = { 8192u };

    (void)build_sid(sid_tmp, 0u, sub_0, 1u);   // S-1-0-0 (Null SID)
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x54300050u));
    (void)build_sid(sid_tmp, 1u, sub_0, 1u);   // S-1-1-0 (Everyone)
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x54300051u));
    (void)build_sid(sid_tmp, 5u, NULL, 0u);    // S-1-5 (0 subauthorities)
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x54300052u));
    (void)build_sid(sid_tmp, 5u, sub_7, 1u);   // S-1-5-7 (ANONYMOUS LOGON)
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x54300053u));
    (void)build_sid(sid_tmp, 5u, sub_11, 1u);  // S-1-5-11 (Authenticated Users)
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x54300054u));
    (void)build_sid(sid_tmp, 5u, sub_18, 1u);  // S-1-5-18 (SYSTEM)
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x54300055u));
    (void)build_sid(sid_tmp, 5u, sub_19, 1u);  // S-1-5-19 (LOCAL SERVICE)
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x54300056u));
    (void)build_sid(sid_tmp, 5u, sub_20, 1u);  // S-1-5-20 (NETWORK SERVICE)
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x54300057u));
    (void)build_sid(sid_tmp, 11u, sub_msa, 6u); // Authority 11 MSA without registered IdProv
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x54300058u));
    (void)build_sid(sid_tmp, 15u, sub_appc, 2u); // S-1-15-2-1 (AppContainer)
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x54300059u));
    (void)build_sid(sid_tmp, 16u, sub_ml, 1u);   // S-1-16-8192 (Mandatory Label)
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x5430005Au));

    // Full 6-byte IdentifierAuthority check (non-zero high byte must not match 5 or 12).
    const BYTE fake_auth_12[6] = { 0u, 0u, 0u, 1u, 0u, 12u };
    const BYTE fake_auth_5[6]  = { 0u, 0u, 0u, 1u, 0u, 5u };
    (void)build_sid_auth(sid_tmp, fake_auth_12, sub_aad_short, 2u);
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x5430005Bu));
    (void)build_sid_auth(sid_tmp, fake_auth_5, sub_ext_short, 2u);
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x5430005Cu));
    (void)build_sid_auth(sid_tmp, fake_auth_5, sub_admins, 2u);
    CHECK(expect_account_type(pLookupType, sid_tmp, Z_ACCT_UNKNOWN, 0x5430005Du));

    // 6. Malformed SIDs in readable memory must fail and zero *out first.
    BYTE bad_rev0[12] = { 0u, 1u, 0u, 0u, 0u, 0u, 0u, 1u, 0u, 0u, 0u, 0u };
    BYTE bad_rev2[12] = { 2u, 1u, 0u, 0u, 0u, 0u, 0u, 5u, 18u, 0u, 0u, 0u };
    BYTE bad_rev0_builtin[16] = {
        0u, 2u, 0u, 0u, 0u, 0u, 0u, 5u,
        32u, 0u, 0u, 0u, 0x20u, 0x02u, 0u, 0u
    };
    BYTE bad_rev2_aad[12] = { 2u, 1u, 0u, 0u, 0u, 0u, 0u, 12u, 1u, 0u, 0u, 0u };
    BYTE bad_count16[80];
    memset(bad_count16, 0, sizeof(bad_count16));
    bad_count16[0] = 1u;
    bad_count16[1] = 16u;
    bad_count16[7] = 5u;
    BYTE bad_count255[1040];
    memset(bad_count255, 0, sizeof(bad_count255));
    bad_count255[0] = 1u;
    bad_count255[1] = 255u;
    bad_count255[7] = 5u;

    const void *bad_sids[] = {
        bad_rev0, bad_rev2, bad_rev0_builtin, bad_rev2_aad, bad_count16, bad_count255
    };
    for (size_t i = 0u; i < sizeof(bad_sids) / sizeof(bad_sids[0]); ++i) {
        ULONG out = 0xDEADBEEFu;
        SetLastError(0x54300060u + (DWORD)i);
        LONG st = pLookupType(bad_sids[i], &out);
        CHECK(is_bad_sid_status(st));
        CHECK(out == 0u);
        CHECK(GetLastError() == 0x54300060u + (DWORD)i);
    }

    // 7. Guard pages (0x4000 stride): RW page0 | PAGE_NOACCESS page1 | PAGE_READONLY page2.
    BYTE *pages = (BYTE *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE * 3u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *page1 = pages + Z_PAGE_STRIDE;
    BYTE *page2 = pages + Z_PAGE_STRIDE * 2u;

    wr_u32(page2, 0x5A5A5A5Au);
    memcpy(page2 + 0x100u, sid_admins, len_admins);

    DWORD old_prot = 0u;
    CHECK(VirtualProtect(page1, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);
    CHECK(VirtualProtect(page2, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot) != FALSE);

    // 7a. Positive exact-end SID reads flush against PAGE_NOACCESS (no over-read).
    memcpy(page1 - len_aad_zero, sid_aad_zero, len_aad_zero);
    CHECK(expect_account_type(pLookupType, page1 - len_aad_zero, Z_ACCT_AAD, 0x54300070u));

    memcpy(page1 - len_builtin, sid_builtin, len_builtin);
    CHECK(expect_account_type(pLookupType, page1 - len_builtin, Z_ACCT_LOCAL, 0x54300071u));

    memcpy(page1 - len_admins, sid_admins, len_admins);
    CHECK(expect_account_type(pLookupType, page1 - len_admins, Z_ACCT_LOCAL, 0x54300072u));

    memcpy(page1 - len_local_child, local_child, len_local_child);
    CHECK(expect_account_type(pLookupType, page1 - len_local_child, Z_ACCT_LOCAL, 0x54300073u));

    memcpy(page1 - len_defapps, sid_defapps, len_defapps);
    CHECK(expect_account_type(pLookupType, page1 - len_defapps, Z_ACCT_UNKNOWN, 0x54300074u));

    memcpy(page1 - len_ext_max15, sid_ext_max15, len_ext_max15);
    CHECK(expect_account_type(
        pLookupType, page1 - len_ext_max15, Z_ACCT_EXTERNAL_DOMAIN, 0x54300075u));

    // 7b. Valid SID on PAGE_READONLY succeeds (input is read-only).
    CHECK(expect_account_type(pLookupType, page2 + 0x100u, Z_ACCT_LOCAL, 0x54300076u));

    // 7c. Exact-end 4-byte *out write flush against PAGE_NOACCESS succeeds (no over-write).
    page1[-5] = 0x6Cu;
    wr_u32(page1 - 4u, 0xDEADBEEFu);
    SetLastError(0x54300077u);
    CHECK(pLookupType(sid_admins, (ULONG *)(void *)(page1 - 4u)) == Z_STATUS_SUCCESS);
    CHECK(rd_u32(page1 - 4u) == Z_ACCT_LOCAL && page1[-5] == 0x6Cu);
    CHECK(GetLastError() == 0x54300077u);

    wr_u32(page1 - 4u, 0xDEADBEEFu);
    SetLastError(0x54300078u);
    CHECK(pLookupType(NULL, (ULONG *)(void *)(page1 - 4u)) == Z_STATUS_SUCCESS);
    CHECK(rd_u32(page1 - 4u) == Z_ACCT_UNKNOWN && page1[-5] == 0x6Cu);
    CHECK(GetLastError() == 0x54300078u);

    // 7d. Negative unreadable / straddling SID pointers fail and zero *out first.
    {
        ULONG out = 0xDEADBEEFu;
        SetLastError(0x54300080u);
        LONG st = pLookupType(page1, &out);
        CHECK(is_bad_sid_mem_status(st) && out == 0u && GetLastError() == 0x54300080u);
    }
    {
        // 8-byte SID header straddles into PAGE_NOACCESS.
        page1[-4] = 1u;
        page1[-3] = 1u;
        page1[-2] = 0u;
        page1[-1] = 0u;
        ULONG out = 0xDEADBEEFu;
        SetLastError(0x54300081u);
        LONG st = pLookupType(page1 - 4u, &out);
        CHECK(is_bad_sid_mem_status(st) && out == 0u && GetLastError() == 0x54300081u);
    }
    {
        // 16-byte SID (subCount=2) with last 4-byte subauthority in PAGE_NOACCESS.
        memcpy(page1 - 12u, sid_admins, 12u);
        ULONG out = 0xDEADBEEFu;
        SetLastError(0x54300082u);
        LONG st = pLookupType(page1 - 12u, &out);
        CHECK(is_bad_sid_mem_status(st) && out == 0u && GetLastError() == 0x54300082u);
    }
    {
        // 28-byte SID (subCount=5) with last 4-byte subauthority in PAGE_NOACCESS.
        memcpy(page1 - 24u, sid_ext_dom, 24u);
        ULONG out = 0xDEADBEEFu;
        SetLastError(0x54300083u);
        LONG st = pLookupType(page1 - 24u, &out);
        CHECK(is_bad_sid_mem_status(st) && out == 0u && GetLastError() == 0x54300083u);
    }
    {
        // Kernel-space SID pointer fails cleanly and zeroes *out.
        ULONG out = 0xDEADBEEFu;
        SetLastError(0x54300084u);
        LONG st = pLookupType((const void *)(uintptr_t)0xFFFF800000000000ULL, &out);
        CHECK(is_bad_sid_mem_status(st) && out == 0u && GetLastError() == 0x54300084u);
    }

    // 7e. Negative NULL / unwritable / straddling / kernel *out pointers fail cleanly.
    SetLastError(0x54300090u);
    CHECK(is_bad_out_status(pLookupType(sid_admins, NULL)));
    CHECK(GetLastError() == 0x54300090u);

    SetLastError(0x54300091u);
    CHECK(is_bad_out_status(pLookupType(NULL, NULL)));
    CHECK(GetLastError() == 0x54300091u);

    SetLastError(0x54300092u);
    CHECK(is_bad_out_status(pLookupType(sid_admins, (ULONG *)(void *)page1)));
    CHECK(GetLastError() == 0x54300092u);

    page1[-2] = 0xA5u;
    page1[-1] = 0xA5u;
    SetLastError(0x54300093u);
    CHECK(is_bad_out_status(pLookupType(sid_admins, (ULONG *)(void *)(page1 - 2u))));
    CHECK(page1[-2] == 0xA5u && page1[-1] == 0xA5u);
    CHECK(GetLastError() == 0x54300093u);

    SetLastError(0x54300094u);
    CHECK(is_bad_out_status(pLookupType(sid_admins, (ULONG *)(void *)page2)));
    CHECK(rd_u32(page2) == 0x5A5A5A5Au);
    CHECK(GetLastError() == 0x54300094u);

    SetLastError(0x54300095u);
    CHECK(is_bad_out_status(
        pLookupType(sid_admins, (ULONG *)(uintptr_t)0xFFFF800000000000ULL)));
    CHECK(GetLastError() == 0x54300095u);

    CHECK(VirtualFree(pages, 0u, MEM_RELEASE) != FALSE);
    CHECK(FreeLibrary(advapi) != FALSE);
    CHECK(FreeLibrary(sechost) != FALSE);

    puts("PASS zero_account543");
    return 0;
}
