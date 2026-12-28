// Dynamic Win64 guest verification for advapi32.dll LSA account APIs:
// LsaCreateAccount, LsaAddPrivilegesToAccount, LsaRemovePrivilegesFromAccount,
// and LsaSetSystemAccessAccount (with interop against LsaOpenPolicy,
// LsaOpenAccount, LsaGetSystemAccessAccount, LsaEnumeratePrivilegesOfAccount,
// LsaEnumerateAccounts, LsaEnumerateAccountRights, LsaDelete, LsaClose,
// and LsaFreeMemory).
#undef _WIN32_WINNT
#include "check.h"
#include <ntsecapi.h>
#include <stddef.h>

#define ST_SUCCESS                0x00000000UL
#define ST_INVALID_HANDLE         0xC0000008UL
#define ST_INVALID_PARAMETER      0xC000000DUL
#define ST_ACCESS_DENIED          0xC0000022UL
#define ST_OBJECT_NAME_NOT_FOUND  0xC0000034UL
#define ST_OBJECT_NAME_COLLISION  0xC0000035UL
#define ST_NO_SUCH_PRIVILEGE      0xC0000060UL
#define ST_PRIVILEGE_NOT_HELD     0xC0000061UL
#define ST_INVALID_SID            0xC0000078UL

#define TEST_ACCOUNT_VIEW                 0x00000001UL
#define TEST_ACCOUNT_ADJUST_PRIVILEGES    0x00000002UL
#define TEST_ACCOUNT_ADJUST_QUOTAS        0x00000004UL
#define TEST_ACCOUNT_ADJUST_SYSTEM_ACCESS 0x00000008UL
#define TEST_ACCOUNT_ALL_ACCESS           (STANDARD_RIGHTS_REQUIRED | 0x0000000FUL)

#define TEST_POLICY_MODE_INTERACTIVE      0x00000001UL
#define TEST_POLICY_MODE_NETWORK          0x00000002UL
#define TEST_POLICY_MODE_BATCH            0x00000004UL
#define TEST_POLICY_MODE_SERVICE          0x00000010UL
#define TEST_POLICY_MODE_DENY_NETWORK     0x00000080UL
#define TEST_POLICY_MODE_REMOTE_INTERACT  0x00000400UL

_Static_assert(sizeof(LSA_OBJECT_ATTRIBUTES) == 48, "Win64 LSA_OBJECT_ATTRIBUTES size");
_Static_assert(sizeof(LUID) == 8, "Win64 LUID size");
_Static_assert(sizeof(LUID_AND_ATTRIBUTES) == 12, "Win64 packed LUID_AND_ATTRIBUTES size");
_Static_assert(offsetof(LUID_AND_ATTRIBUTES, Luid) == 0, "LUID_AND_ATTRIBUTES.Luid");
_Static_assert(offsetof(LUID_AND_ATTRIBUTES, Attributes) == 8, "LUID_AND_ATTRIBUTES.Attributes");
_Static_assert(sizeof(PRIVILEGE_SET) == 20, "Win64 PRIVILEGE_SET size");
_Static_assert(offsetof(PRIVILEGE_SET, PrivilegeCount) == 0, "PRIVILEGE_SET.PrivilegeCount");
_Static_assert(offsetof(PRIVILEGE_SET, Control) == 4, "PRIVILEGE_SET.Control");
_Static_assert(offsetof(PRIVILEGE_SET, Privilege) == 8, "PRIVILEGE_SET.Privilege");

typedef NTSTATUS (WINAPI *lsa_create_account_fn)(LSA_HANDLE, PSID, ACCESS_MASK, PLSA_HANDLE);
typedef NTSTATUS (WINAPI *lsa_open_account_fn)(LSA_HANDLE, PSID, ACCESS_MASK, PLSA_HANDLE);
typedef NTSTATUS (WINAPI *lsa_add_privs_fn)(LSA_HANDLE, PPRIVILEGE_SET);
typedef NTSTATUS (WINAPI *lsa_rem_privs_fn)(LSA_HANDLE, BOOLEAN, PPRIVILEGE_SET);
typedef NTSTATUS (WINAPI *lsa_enum_privs_acct_fn)(LSA_HANDLE, PPRIVILEGE_SET *);
typedef NTSTATUS (WINAPI *lsa_get_sys_access_fn)(LSA_HANDLE, PULONG);
typedef NTSTATUS (WINAPI *lsa_set_sys_access_fn)(LSA_HANDLE, ULONG);
typedef NTSTATUS (WINAPI *lsa_enum_accounts_fn)(LSA_HANDLE, PLSA_ENUMERATION_HANDLE, PVOID *, ULONG, PULONG);
typedef NTSTATUS (WINAPI *lsa_delete_fn)(LSA_HANDLE);

static void write_ptr(BYTE *slot, void *val) {
    memcpy(slot, &val, sizeof(val));
}

static void *read_ptr(const BYTE *slot) {
    void *val = NULL;
    memcpy(&val, slot, sizeof(val));
    return val;
}

static void pack_priv_set2(
    BYTE *raw,
    ULONG count,
    ULONG control,
    ULONG luid0,
    ULONG attr0,
    ULONG luid1,
    ULONG attr1
) {
    raw[0] = 0xA5;
    memcpy(raw + 1, &count, 4);
    memcpy(raw + 5, &control, 4);
    LUID_AND_ATTRIBUTES entries[2];
    memset(entries, 0, sizeof(entries));
    entries[0].Luid.LowPart = luid0;
    entries[0].Attributes = attr0;
    entries[1].Luid.LowPart = luid1;
    entries[1].Attributes = attr1;
    memcpy(raw + 9, entries, sizeof(entries));
    raw[9 + sizeof(entries)] = 0xA5;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(adv != NULL && is_port_builtin(adv));

    __typeof__(&LsaOpenPolicy) pOpenPolicy = (void *)GetProcAddress(adv, "LsaOpenPolicy");
    __typeof__(&LsaClose) pClose = (void *)GetProcAddress(adv, "LsaClose");
    __typeof__(&LsaFreeMemory) pFree = (void *)GetProcAddress(adv, "LsaFreeMemory");
    __typeof__(&LsaEnumerateAccountRights) pEnumRights =
        (void *)GetProcAddress(adv, "LsaEnumerateAccountRights");
    lsa_create_account_fn pCreate =
        (lsa_create_account_fn)(void *)GetProcAddress(adv, "LsaCreateAccount");
    lsa_open_account_fn pOpen =
        (lsa_open_account_fn)(void *)GetProcAddress(adv, "LsaOpenAccount");
    lsa_add_privs_fn pAddPrivs =
        (lsa_add_privs_fn)(void *)GetProcAddress(adv, "LsaAddPrivilegesToAccount");
    lsa_rem_privs_fn pRemPrivs =
        (lsa_rem_privs_fn)(void *)GetProcAddress(adv, "LsaRemovePrivilegesFromAccount");
    lsa_enum_privs_acct_fn pEnumPrivs =
        (lsa_enum_privs_acct_fn)(void *)GetProcAddress(adv, "LsaEnumeratePrivilegesOfAccount");
    lsa_get_sys_access_fn pGetSys =
        (lsa_get_sys_access_fn)(void *)GetProcAddress(adv, "LsaGetSystemAccessAccount");
    lsa_set_sys_access_fn pSetSys =
        (lsa_set_sys_access_fn)(void *)GetProcAddress(adv, "LsaSetSystemAccessAccount");
    lsa_enum_accounts_fn pEnumAccts =
        (lsa_enum_accounts_fn)(void *)GetProcAddress(adv, "LsaEnumerateAccounts");
    lsa_delete_fn pDelete =
        (lsa_delete_fn)(void *)GetProcAddress(adv, "LsaDelete");
    CHECK(pOpenPolicy && pClose && pFree && pEnumRights && pCreate && pOpen &&
          pAddPrivs && pRemPrivs && pEnumPrivs && pGetSys && pSetSys && pEnumAccts && pDelete);

    LSA_OBJECT_ATTRIBUTES oa;
    memset(&oa, 0, sizeof(oa));
    oa.Length = sizeof(oa);

    LSA_HANDLE pol = NULL;
    CHECK((ULONG)pOpenPolicy(NULL, &oa, POLICY_EXECUTE, &pol) == ST_SUCCESS && pol != NULL);

    /* Synthetic account SID: S-1-5-21-88001-88002-88003-1001 */
    static const BYTE acct_sid[28] = {
        1, 5, 0, 0, 0, 0, 0, 5,
        21, 0, 0, 0,
        0xC1, 0x57, 0x01, 0x00,
        0xC2, 0x57, 0x01, 0x00,
        0xC3, 0x57, 0x01, 0x00,
        0xE9, 0x03, 0x00, 0x00
    };
    static const BYTE bad_sid[12] = { 2, 1, 0, 0, 0, 0, 0, 5, 1, 0, 0, 0 };

    BYTE unaligned_sid[sizeof(acct_sid) + 2];
    unaligned_sid[0] = 0xA5;
    memcpy(unaligned_sid + 1, acct_sid, sizeof(acct_sid));
    unaligned_sid[sizeof(acct_sid) + 1] = 0xA5;

    BYTE unaligned_out[sizeof(LSA_HANDLE) + 2];
    memset(unaligned_out, 0x5A, sizeof(unaligned_out));

    BYTE priv_raw[2 + 8 + 2 * sizeof(LUID_AND_ATTRIBUTES)];
    pack_priv_set2(priv_raw, 1, 0, 17, SE_PRIVILEGE_ENABLED, 0, 0);

    /* 1. LsaCreateAccount negative parameter, handle, access, and unaligned output checks. */
    CHECK((ULONG)pCreate(pol, (PSID)(unaligned_sid + 1), TEST_ACCOUNT_ALL_ACCESS, NULL) ==
          ST_INVALID_PARAMETER);

    write_ptr(unaligned_out + 1, (void *)(uintptr_t)0x1234);
    CHECK((ULONG)pCreate(pol, NULL, TEST_ACCOUNT_ALL_ACCESS, (PLSA_HANDLE)(unaligned_out + 1)) ==
          ST_INVALID_PARAMETER);
    CHECK(read_ptr(unaligned_out + 1) == NULL);
    CHECK(unaligned_out[0] == 0x5A && unaligned_out[sizeof(LSA_HANDLE) + 1] == 0x5A);

    write_ptr(unaligned_out + 1, (void *)(uintptr_t)0x1234);
    CHECK((ULONG)pCreate(NULL, (PSID)(unaligned_sid + 1), TEST_ACCOUNT_ALL_ACCESS,
                         (PLSA_HANDLE)(unaligned_out + 1)) == ST_INVALID_HANDLE);
    CHECK(read_ptr(unaligned_out + 1) == NULL);

    /* Standard policy handle (POLICY_EXECUTE) lacks POLICY_CREATE_ACCOUNT. */
    write_ptr(unaligned_out + 1, (void *)(uintptr_t)0x1234);
    CHECK((ULONG)pCreate(pol, (PSID)(unaligned_sid + 1), TEST_ACCOUNT_ALL_ACCESS,
                         (PLSA_HANDLE)(unaligned_out + 1)) == ST_ACCESS_DENIED);
    CHECK(read_ptr(unaligned_out + 1) == NULL);
    CHECK(unaligned_sid[0] == 0xA5 && unaligned_sid[sizeof(acct_sid) + 1] == 0xA5);

    /* 2. Privilege and system-access APIs reject NULL, Policy, and non-LSA handles. */
    HANDLE ev = CreateEventA(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    LSA_HANDLE bad_handles[3] = { NULL, pol, (LSA_HANDLE)ev };
    for (int i = 0; i < 3; ++i) {
        CHECK((ULONG)pAddPrivs(bad_handles[i], NULL) == ST_INVALID_PARAMETER);
        CHECK((ULONG)pAddPrivs(bad_handles[i], (PPRIVILEGE_SET)(priv_raw + 1)) == ST_INVALID_HANDLE);
        CHECK((ULONG)pRemPrivs(bad_handles[i], FALSE, NULL) == ST_INVALID_PARAMETER);
        CHECK((ULONG)pRemPrivs(bad_handles[i], TRUE, (PPRIVILEGE_SET)(priv_raw + 1)) ==
              ST_INVALID_PARAMETER);
        CHECK((ULONG)pRemPrivs(bad_handles[i], TRUE, NULL) == ST_INVALID_HANDLE);
        CHECK((ULONG)pRemPrivs(bad_handles[i], FALSE, (PPRIVILEGE_SET)(priv_raw + 1)) ==
              ST_INVALID_HANDLE);
        CHECK((ULONG)pSetSys(bad_handles[i], TEST_POLICY_MODE_INTERACTIVE) == ST_INVALID_HANDLE);
    }
    CHECK(CloseHandle(ev));

    /* 3. Standard user can open default guest account read-only; all writes/deletes denied. */
    LSA_ENUMERATION_HANDLE cursor = 0;
    PVOID enum_buf = NULL;
    ULONG enum_count = 0;
    CHECK((ULONG)pEnumAccts(pol, &cursor, &enum_buf, 128, &enum_count) == ST_SUCCESS);
    CHECK(enum_buf != NULL && enum_count >= 1);
    PSID default_sid = ((PLSA_ENUMERATION_INFORMATION)enum_buf)->Sid;
    CHECK(default_sid != NULL);

    LSA_HANDLE ro_acct = NULL;
    CHECK((ULONG)pOpen(pol, default_sid, MAXIMUM_ALLOWED, &ro_acct) == ST_SUCCESS && ro_acct != NULL);
    CHECK((ULONG)pFree(enum_buf) == ST_SUCCESS);

    ULONG sys_mask = 0xDEADBEEFUL;
    CHECK((ULONG)pGetSys(ro_acct, &sys_mask) == ST_SUCCESS && sys_mask == 0);
    PPRIVILEGE_SET ro_privs = NULL;
    CHECK((ULONG)pEnumPrivs(ro_acct, &ro_privs) == ST_SUCCESS && ro_privs != NULL);
    CHECK(ro_privs->PrivilegeCount == 1 && ro_privs->Privilege[0].Luid.LowPart == 23);
    CHECK((ULONG)pFree(ro_privs) == ST_SUCCESS);

    CHECK((ULONG)pAddPrivs(ro_acct, (PPRIVILEGE_SET)(priv_raw + 1)) == ST_ACCESS_DENIED);
    CHECK((ULONG)pRemPrivs(ro_acct, TRUE, NULL) == ST_ACCESS_DENIED);
    CHECK((ULONG)pRemPrivs(ro_acct, FALSE, (PPRIVILEGE_SET)(priv_raw + 1)) == ST_ACCESS_DENIED);
    CHECK((ULONG)pSetSys(ro_acct, TEST_POLICY_MODE_INTERACTIVE) == ST_ACCESS_DENIED);
    CHECK((ULONG)pDelete(ro_acct) == ST_ACCESS_DENIED);
    CHECK((ULONG)pGetSys(ro_acct, &sys_mask) == ST_SUCCESS && sys_mask == 0);
    CHECK((ULONG)pClose(ro_acct) == ST_SUCCESS);
    CHECK((ULONG)pAddPrivs(ro_acct, (PPRIVILEGE_SET)(priv_raw + 1)) == ST_INVALID_HANDLE);
    CHECK((ULONG)pSetSys(ro_acct, 0) == ST_INVALID_HANDLE);

    /* 4. Administrative boundary: standard guest gets ACCESS_DENIED on POLICY_CREATE_ACCOUNT;
          if running elevated, verify full create/add/remove/system-access/delete lifecycle. */
    LSA_HANDLE admin_pol = (LSA_HANDLE)(uintptr_t)0x9999;
    ULONG admin_rc = (ULONG)pOpenPolicy(
        NULL, &oa, POLICY_CREATE_ACCOUNT | POLICY_VIEW_LOCAL_INFORMATION | POLICY_LOOKUP_NAMES,
        &admin_pol);
    CHECK(admin_rc == ST_ACCESS_DENIED || admin_rc == ST_SUCCESS);
    if (admin_rc == ST_ACCESS_DENIED) {
        CHECK(admin_pol == NULL);
    } else {
        CHECK(admin_pol != NULL);

        /* Invalid SID, ACCESS_SYSTEM_SECURITY, and unknown access bits fail without creating. */
        LSA_HANDLE tmp = (LSA_HANDLE)(uintptr_t)1;
        CHECK((ULONG)pCreate(admin_pol, (PSID)bad_sid, TEST_ACCOUNT_ALL_ACCESS, &tmp) ==
              ST_INVALID_SID && tmp == NULL);
        CHECK((ULONG)pCreate(admin_pol, (PSID)(unaligned_sid + 1), ACCESS_SYSTEM_SECURITY, &tmp) ==
              ST_PRIVILEGE_NOT_HELD && tmp == NULL);
        CHECK((ULONG)pCreate(admin_pol, (PSID)(unaligned_sid + 1), 0x00000010UL, &tmp) ==
              ST_ACCESS_DENIED && tmp == NULL);

        /* Create synthetic account with unaligned SID and unaligned output handle. */
        CHECK((ULONG)pCreate(admin_pol, (PSID)(unaligned_sid + 1), TEST_ACCOUNT_ALL_ACCESS,
                             (PLSA_HANDLE)(unaligned_out + 1)) == ST_SUCCESS);
        LSA_HANDLE acct = (LSA_HANDLE)read_ptr(unaligned_out + 1);
        CHECK(acct != NULL);
        CHECK(unaligned_out[0] == 0x5A && unaligned_out[sizeof(LSA_HANDLE) + 1] == 0x5A);

        /* Duplicate creation collides. */
        tmp = (LSA_HANDLE)(uintptr_t)1;
        CHECK((ULONG)pCreate(admin_pol, (PSID)acct_sid, TEST_ACCOUNT_VIEW, &tmp) ==
              ST_OBJECT_NAME_COLLISION && tmp == NULL);

        /* Initial privileges empty, initial system access 0. */
        CHECK((ULONG)pGetSys(acct, &sys_mask) == ST_SUCCESS && sys_mask == 0);
        PPRIVILEGE_SET pset = NULL;
        CHECK((ULONG)pEnumPrivs(acct, &pset) == ST_SUCCESS && pset != NULL);
        CHECK(pset->PrivilegeCount == 0);
        CHECK((ULONG)pFree(pset) == ST_SUCCESS);

        /* Add SeBackup (17) + SeRestore (18) from unaligned PRIVILEGE_SET. */
        pack_priv_set2(priv_raw, 2, 0, 17, SE_PRIVILEGE_ENABLED, 18, SE_PRIVILEGE_ENABLED_BY_DEFAULT);
        CHECK((ULONG)pAddPrivs(acct, (PPRIVILEGE_SET)(priv_raw + 1)) == ST_SUCCESS);
        CHECK((ULONG)pEnumPrivs(acct, &pset) == ST_SUCCESS && pset != NULL);
        CHECK(pset->PrivilegeCount == 2);
        LUID_AND_ATTRIBUTES got[2];
        memcpy(got, (const BYTE *)pset + offsetof(PRIVILEGE_SET, Privilege), sizeof(got));
        CHECK(got[0].Luid.LowPart == 17 && got[0].Attributes == SE_PRIVILEGE_ENABLED);
        CHECK(got[1].Luid.LowPart == 18 && got[1].Attributes == SE_PRIVILEGE_ENABLED_BY_DEFAULT);
        CHECK((ULONG)pFree(pset) == ST_SUCCESS);

        /* Atomic unknown LUID check: valid SeDebug (20) + unknown (99999) leaves set untouched. */
        pack_priv_set2(priv_raw, 2, 0, 20, SE_PRIVILEGE_ENABLED, 99999, 0);
        CHECK((ULONG)pAddPrivs(acct, (PPRIVILEGE_SET)(priv_raw + 1)) == ST_NO_SUCH_PRIVILEGE);
        CHECK((ULONG)pEnumPrivs(acct, &pset) == ST_SUCCESS && pset != NULL);
        CHECK(pset->PrivilegeCount == 2);
        CHECK((ULONG)pFree(pset) == ST_SUCCESS);

        /* Remove single privilege (17), then remove all. */
        pack_priv_set2(priv_raw, 1, 0, 17, 0, 0, 0);
        CHECK((ULONG)pRemPrivs(acct, FALSE, (PPRIVILEGE_SET)(priv_raw + 1)) == ST_SUCCESS);
        CHECK((ULONG)pEnumPrivs(acct, &pset) == ST_SUCCESS && pset != NULL);
        CHECK(pset->PrivilegeCount == 1 && pset->Privilege[0].Luid.LowPart == 18);
        CHECK((ULONG)pFree(pset) == ST_SUCCESS);

        CHECK((ULONG)pRemPrivs(acct, TRUE, NULL) == ST_SUCCESS);
        CHECK((ULONG)pEnumPrivs(acct, &pset) == ST_SUCCESS && pset != NULL);
        CHECK(pset->PrivilegeCount == 0);
        CHECK((ULONG)pFree(pset) == ST_SUCCESS);

        /* Set system access: reject invalid bits, accept documented POLICY_MODE_* flags. */
        CHECK((ULONG)pSetSys(acct, 0x00000008UL) == ST_INVALID_PARAMETER);
        CHECK((ULONG)pSetSys(acct, 0x00001000UL) == ST_INVALID_PARAMETER);
        ULONG modes = TEST_POLICY_MODE_INTERACTIVE | TEST_POLICY_MODE_SERVICE |
                      TEST_POLICY_MODE_DENY_NETWORK | TEST_POLICY_MODE_REMOTE_INTERACT;
        CHECK((ULONG)pSetSys(acct, modes) == ST_SUCCESS);
        CHECK((ULONG)pGetSys(acct, &sys_mask) == ST_SUCCESS && sys_mask == modes);

        PLSA_UNICODE_STRING rights = NULL;
        ULONG rights_count = 0;
        CHECK((ULONG)pEnumRights(admin_pol, (PSID)acct_sid, &rights, &rights_count) == ST_SUCCESS);
        CHECK(rights != NULL && rights_count == 4);
        CHECK((ULONG)pFree(rights) == ST_SUCCESS);

        /* Narrow view-only handle denies mutations, observes deletion, and closes cleanly. */
        LSA_HANDLE view_h = NULL;
        CHECK((ULONG)pOpen(admin_pol, (PSID)acct_sid, TEST_ACCOUNT_VIEW, &view_h) == ST_SUCCESS &&
              view_h != NULL);
        CHECK((ULONG)pSetSys(view_h, 0) == ST_ACCESS_DENIED);
        CHECK((ULONG)pDelete(view_h) == ST_ACCESS_DENIED);

        CHECK((ULONG)pDelete(acct) == ST_SUCCESS);
        CHECK((ULONG)pClose(acct) == ST_INVALID_HANDLE);
        CHECK((ULONG)pGetSys(view_h, &sys_mask) == ST_OBJECT_NAME_NOT_FOUND);
        CHECK((ULONG)pClose(view_h) == ST_SUCCESS);
        CHECK((ULONG)pClose(admin_pol) == ST_SUCCESS);
    }

    /* 5. Closed policy handle is rejected by LsaCreateAccount. */
    CHECK((ULONG)pClose(pol) == ST_SUCCESS);
    CHECK((ULONG)pCreate(pol, (PSID)acct_sid, TEST_ACCOUNT_ALL_ACCESS,
                         (PLSA_HANDLE)(unaligned_out + 1)) == ST_INVALID_HANDLE);

    puts("PASS zero_lsaaccounts");
    return 0;
}
