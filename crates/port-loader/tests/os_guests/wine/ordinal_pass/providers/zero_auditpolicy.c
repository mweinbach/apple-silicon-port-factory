// Guest-local Windows Audit Policy API verification for sechost.dll and advapi32.dll.
// Exercises system policy, per-user policy, per-user enumeration, effective policy
// (by SID and token), audit security descriptor, global SACL (W/A), category/subcategory
// lookups (W/A/ID), memory ownership (AuditFree vs LocalFree), unaligned buffers,
// atomicity, and negative/error paths via GetProcAddress.
#undef _WIN32_WINNT
#include "check.h"
#include <ntsecapi.h>
#include <stddef.h>

_Static_assert(sizeof(AUDIT_POLICY_INFORMATION) == 36, "Win64 AUDIT_POLICY_INFORMATION size");
_Static_assert(offsetof(AUDIT_POLICY_INFORMATION, AuditSubCategoryGuid) == 0, "AuditSubCategoryGuid offset");
_Static_assert(offsetof(AUDIT_POLICY_INFORMATION, AuditingInformation) == 16, "AuditingInformation offset");
_Static_assert(offsetof(AUDIT_POLICY_INFORMATION, AuditCategoryGuid) == 20, "AuditCategoryGuid offset");
_Static_assert(sizeof(POLICY_AUDIT_SID_ARRAY) == 16, "Win64 POLICY_AUDIT_SID_ARRAY size");
_Static_assert(offsetof(POLICY_AUDIT_SID_ARRAY, UsersCount) == 0, "UsersCount offset");
_Static_assert(offsetof(POLICY_AUDIT_SID_ARRAY, UserSidArray) == 8, "UserSidArray offset");

typedef BOOLEAN (WINAPI *audit_set_sys_fn)(PCAUDIT_POLICY_INFORMATION, ULONG);
typedef BOOLEAN (WINAPI *audit_query_sys_fn)(const GUID *, ULONG, PAUDIT_POLICY_INFORMATION *);
typedef BOOLEAN (WINAPI *audit_set_user_fn)(const PSID, PCAUDIT_POLICY_INFORMATION, ULONG);
typedef BOOLEAN (WINAPI *audit_query_user_fn)(const PSID, const GUID *, ULONG, PAUDIT_POLICY_INFORMATION *);
typedef BOOLEAN (WINAPI *audit_enum_user_fn)(PPOLICY_AUDIT_SID_ARRAY *);
typedef BOOLEAN (WINAPI *audit_eff_sid_fn)(const PSID, const GUID *, ULONG, PAUDIT_POLICY_INFORMATION *);
typedef BOOLEAN (WINAPI *audit_eff_tok_fn)(HANDLE, const GUID *, ULONG, PAUDIT_POLICY_INFORMATION *);
typedef BOOLEAN (WINAPI *audit_query_sec_fn)(SECURITY_INFORMATION, PSECURITY_DESCRIPTOR *);
typedef BOOLEAN (WINAPI *audit_set_sec_fn)(SECURITY_INFORMATION, PSECURITY_DESCRIPTOR);
typedef BOOLEAN (WINAPI *audit_query_sacl_w_fn)(PCWSTR, PACL *);
typedef BOOLEAN (WINAPI *audit_set_sacl_w_fn)(PCWSTR, PACL);
typedef BOOLEAN (WINAPI *audit_query_sacl_a_fn)(PCSTR, PACL *);
typedef BOOLEAN (WINAPI *audit_set_sacl_a_fn)(PCSTR, PACL);
typedef BOOLEAN (WINAPI *audit_enum_cats_fn)(GUID **, PULONG);
typedef BOOLEAN (WINAPI *audit_enum_subs_fn)(const GUID *, BOOLEAN, GUID **, PULONG);
typedef VOID (WINAPI *audit_free_fn)(PVOID);
typedef BOOLEAN (WINAPI *audit_lookup_cat_w_fn)(const GUID *, LPWSTR *);
typedef BOOLEAN (WINAPI *audit_lookup_sub_w_fn)(const GUID *, LPWSTR *);
typedef BOOLEAN (WINAPI *audit_lookup_cat_a_fn)(const GUID *, LPSTR *);
typedef BOOLEAN (WINAPI *audit_lookup_sub_a_fn)(const GUID *, LPSTR *);
typedef BOOLEAN (WINAPI *audit_cat_guid_from_id_fn)(POLICY_AUDIT_EVENT_TYPE, GUID *);
typedef BOOLEAN (WINAPI *audit_cat_id_from_guid_fn)(const GUID *, PPOLICY_AUDIT_EVENT_TYPE);

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

int main(void) {
    HMODULE sec = LoadLibraryA("sechost.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(sec != NULL && adv != NULL);

    /* sechost.dll Audit* exports */
    audit_enum_cats_fn secEnumCats = (audit_enum_cats_fn)(void *)GetProcAddress(sec, "AuditEnumerateCategories");
    audit_enum_subs_fn secEnumSubs = (audit_enum_subs_fn)(void *)GetProcAddress(sec, "AuditEnumerateSubCategories");
    audit_free_fn secFree = (audit_free_fn)(void *)GetProcAddress(sec, "AuditFree");
    audit_set_sys_fn secSetSys = (audit_set_sys_fn)(void *)GetProcAddress(sec, "AuditSetSystemPolicy");
    audit_query_sys_fn secQuerySys = (audit_query_sys_fn)(void *)GetProcAddress(sec, "AuditQuerySystemPolicy");
    audit_set_user_fn secSetUser = (audit_set_user_fn)(void *)GetProcAddress(sec, "AuditSetPerUserPolicy");
    audit_query_user_fn secQueryUser = (audit_query_user_fn)(void *)GetProcAddress(sec, "AuditQueryPerUserPolicy");
    audit_enum_user_fn secEnumUser = (audit_enum_user_fn)(void *)GetProcAddress(sec, "AuditEnumeratePerUserPolicy");
    audit_eff_sid_fn secEffSid = (audit_eff_sid_fn)(void *)GetProcAddress(sec, "AuditComputeEffectivePolicyBySid");
    audit_query_sec_fn secQuerySec = (audit_query_sec_fn)(void *)GetProcAddress(sec, "AuditQuerySecurity");
    audit_set_sec_fn secSetSec = (audit_set_sec_fn)(void *)GetProcAddress(sec, "AuditSetSecurity");
    audit_query_sacl_w_fn secQuerySaclW = (audit_query_sacl_w_fn)(void *)GetProcAddress(sec, "AuditQueryGlobalSaclW");
    audit_set_sacl_w_fn secSetSaclW = (audit_set_sacl_w_fn)(void *)GetProcAddress(sec, "AuditSetGlobalSaclW");
    CHECK(secEnumCats && secEnumSubs && secFree);
    CHECK(secSetSys && secQuerySys && secSetUser && secQueryUser && secEnumUser && secEffSid);
    CHECK(secQuerySec && secSetSec && secQuerySaclW && secSetSaclW);

    /* advapi32.dll Audit* exports */
    audit_query_sys_fn advQuerySys = (audit_query_sys_fn)(void *)GetProcAddress(adv, "AuditQuerySystemPolicy");
    audit_set_sys_fn advSetSys = (audit_set_sys_fn)(void *)GetProcAddress(adv, "AuditSetSystemPolicy");
    audit_query_user_fn advQueryUser = (audit_query_user_fn)(void *)GetProcAddress(adv, "AuditQueryPerUserPolicy");
    audit_set_user_fn advSetUser = (audit_set_user_fn)(void *)GetProcAddress(adv, "AuditSetPerUserPolicy");
    audit_enum_user_fn advEnumUser = (audit_enum_user_fn)(void *)GetProcAddress(adv, "AuditEnumeratePerUserPolicy");
    audit_eff_sid_fn advEffSid = (audit_eff_sid_fn)(void *)GetProcAddress(adv, "AuditComputeEffectivePolicyBySid");
    audit_eff_tok_fn advEffTok = (audit_eff_tok_fn)(void *)GetProcAddress(adv, "AuditComputeEffectivePolicyByToken");
    audit_query_sec_fn advQuerySec = (audit_query_sec_fn)(void *)GetProcAddress(adv, "AuditQuerySecurity");
    audit_set_sec_fn advSetSec = (audit_set_sec_fn)(void *)GetProcAddress(adv, "AuditSetSecurity");
    audit_query_sacl_w_fn advQuerySaclW = (audit_query_sacl_w_fn)(void *)GetProcAddress(adv, "AuditQueryGlobalSaclW");
    audit_set_sacl_w_fn advSetSaclW = (audit_set_sacl_w_fn)(void *)GetProcAddress(adv, "AuditSetGlobalSaclW");
    audit_query_sacl_a_fn advQuerySaclA = (audit_query_sacl_a_fn)(void *)GetProcAddress(adv, "AuditQueryGlobalSaclA");
    audit_set_sacl_a_fn advSetSaclA = (audit_set_sacl_a_fn)(void *)GetProcAddress(adv, "AuditSetGlobalSaclA");
    audit_enum_cats_fn advEnumCats = (audit_enum_cats_fn)(void *)GetProcAddress(adv, "AuditEnumerateCategories");
    audit_enum_subs_fn advEnumSubs = (audit_enum_subs_fn)(void *)GetProcAddress(adv, "AuditEnumerateSubCategories");
    audit_free_fn advFree = (audit_free_fn)(void *)GetProcAddress(adv, "AuditFree");
    audit_lookup_cat_w_fn advCatNameW = (audit_lookup_cat_w_fn)(void *)GetProcAddress(adv, "AuditLookupCategoryNameW");
    audit_lookup_sub_w_fn advSubNameW = (audit_lookup_sub_w_fn)(void *)GetProcAddress(adv, "AuditLookupSubCategoryNameW");
    audit_lookup_cat_a_fn advCatNameA = (audit_lookup_cat_a_fn)(void *)GetProcAddress(adv, "AuditLookupCategoryNameA");
    audit_lookup_sub_a_fn advSubNameA = (audit_lookup_sub_a_fn)(void *)GetProcAddress(adv, "AuditLookupSubCategoryNameA");
    audit_cat_guid_from_id_fn advGuidFromId = (audit_cat_guid_from_id_fn)(void *)GetProcAddress(adv, "AuditLookupCategoryGuidFromCategoryId");
    audit_cat_id_from_guid_fn advIdFromGuid = (audit_cat_id_from_guid_fn)(void *)GetProcAddress(adv, "AuditLookupCategoryIdFromCategoryGuid");
    CHECK(advQuerySys && advSetSys && advQueryUser && advSetUser && advEnumUser && advEffSid && advEffTok);
    CHECK(advQuerySec && advSetSec && advQuerySaclW && advSetSaclW && advQuerySaclA && advSetSaclA);
    CHECK(advEnumCats && advEnumSubs && advFree && advCatNameW && advSubNameW && advCatNameA && advSubNameA);
    CHECK(advGuidFromId && advIdFromGuid);

    /* Security helper functions from advapi32.dll */
    __typeof__(&InitializeSecurityDescriptor) pInitSD = (void *)GetProcAddress(adv, "InitializeSecurityDescriptor");
    __typeof__(&IsValidSecurityDescriptor) pValidSD = (void *)GetProcAddress(adv, "IsValidSecurityDescriptor");
    __typeof__(&GetSecurityDescriptorDacl) pGetDacl = (void *)GetProcAddress(adv, "GetSecurityDescriptorDacl");
    __typeof__(&GetSecurityDescriptorSacl) pGetSacl = (void *)GetProcAddress(adv, "GetSecurityDescriptorSacl");
    __typeof__(&SetSecurityDescriptorDacl) pSetDacl = (void *)GetProcAddress(adv, "SetSecurityDescriptorDacl");
    __typeof__(&SetSecurityDescriptorSacl) pSetSacl = (void *)GetProcAddress(adv, "SetSecurityDescriptorSacl");
    __typeof__(&InitializeAcl) pInitAcl = (void *)GetProcAddress(adv, "InitializeAcl");
    __typeof__(&IsValidAcl) pValidAcl = (void *)GetProcAddress(adv, "IsValidAcl");
    __typeof__(&AddAccessAllowedAce) pAddAllowAce = (void *)GetProcAddress(adv, "AddAccessAllowedAce");
    __typeof__(&AddAuditAccessAce) pAddAuditAce = (void *)GetProcAddress(adv, "AddAuditAccessAce");
    __typeof__(&AllocateAndInitializeSid) pAllocSid = (void *)GetProcAddress(adv, "AllocateAndInitializeSid");
    __typeof__(&FreeSid) pFreeSid = (void *)GetProcAddress(adv, "FreeSid");
    __typeof__(&EqualSid) pEqualSid = (void *)GetProcAddress(adv, "EqualSid");
    __typeof__(&OpenProcessToken) pOpenProcTok = (void *)GetProcAddress(adv, "OpenProcessToken");
    __typeof__(&GetTokenInformation) pGetTokInfo = (void *)GetProcAddress(adv, "GetTokenInformation");
    CHECK(pInitSD && pValidSD && pGetDacl && pGetSacl && pSetDacl && pSetSacl);
    CHECK(pInitAcl && pValidAcl && pAddAllowAce && pAddAuditAce && pAllocSid && pFreeSid && pEqualSid);
    CHECK(pOpenProcTok && pGetTokInfo);

    /* 1. Enumerate categories & subcategories and verify ID/GUID & A/W lookups */
    GUID *cats = NULL;
    ULONG cat_count = 0;
    CHECK(secEnumCats(&cats, &cat_count) == TRUE && cat_count == 9 && cats != NULL);

    GUID cat1_guid;
    BYTE unaligned_guid[17];
    memset(unaligned_guid, 0xCC, sizeof(unaligned_guid));
    CHECK(advGuidFromId(AuditCategoryLogon, (GUID *)(unaligned_guid + 1)) == TRUE);
    CHECK(unaligned_guid[0] == 0xCC);
    memcpy(&cat1_guid, unaligned_guid + 1, sizeof(GUID));
    CHECK(guid_eq(&cat1_guid, &cats[1]));

    BYTE unaligned_id[5];
    memset(unaligned_id, 0xDD, sizeof(unaligned_id));
    CHECK(advIdFromGuid((const GUID *)(unaligned_guid + 1), (PPOLICY_AUDIT_EVENT_TYPE)(unaligned_id + 1)) == TRUE);
    POLICY_AUDIT_EVENT_TYPE round_id = (POLICY_AUDIT_EVENT_TYPE)99;
    memcpy(&round_id, unaligned_id + 1, sizeof(round_id));
    CHECK(round_id == AuditCategoryLogon);
    CHECK(advGuidFromId((POLICY_AUDIT_EVENT_TYPE)99, &cat1_guid) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    LPSTR cat1_a = NULL;
    LPWSTR cat1_w = NULL;
    CHECK(advCatNameA(&cat1_guid, &cat1_a) == TRUE && strcmp(cat1_a, "Logon/Logoff") == 0);
    CHECK(advCatNameW(&cat1_guid, &cat1_w) == TRUE && wcscmp(cat1_w, L"Logon/Logoff") == 0);
    advFree(cat1_a);
    secFree(cat1_w);

    GUID *logon_subs = NULL;
    ULONG logon_sub_count = 0;
    CHECK(advEnumSubs(&cat1_guid, FALSE, &logon_subs, &logon_sub_count) == TRUE && logon_sub_count >= 2);
    GUID sub_logon = logon_subs[0];
    GUID sub_logoff = logon_subs[1];

    LPSTR sub_a = NULL;
    LPWSTR sub_w = NULL;
    CHECK(advSubNameA(&sub_logon, &sub_a) == TRUE && strcmp(sub_a, "Logon") == 0);
    CHECK(advSubNameW(&sub_logon, &sub_w) == TRUE && wcscmp(sub_w, L"Logon") == 0);
    secFree(sub_a);
    advFree(sub_w);

    GUID unknown_guid;
    memset(&unknown_guid, 0xEE, sizeof(unknown_guid));
    CHECK(advIdFromGuid(&unknown_guid, &round_id) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(advCatNameA(&unknown_guid, &cat1_a) == FALSE && GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(advSubNameA(&unknown_guid, &sub_a) == FALSE && GetLastError() == ERROR_FILE_NOT_FOUND);

    /* 2. System audit policy: unaligned set via sechost, cross-DLL query via advapi32, atomicity */
    BYTE sys_in_raw[1 + 2 * sizeof(AUDIT_POLICY_INFORMATION)];
    memset(sys_in_raw, 0xA5, sizeof(sys_in_raw));
    AUDIT_POLICY_INFORMATION pair[2];
    memset(pair, 0, sizeof(pair));
    pair[0].AuditSubCategoryGuid = sub_logon;
    pair[0].AuditingInformation = POLICY_AUDIT_EVENT_SUCCESS | POLICY_AUDIT_EVENT_FAILURE;
    pair[1].AuditSubCategoryGuid = sub_logoff;
    pair[1].AuditingInformation = POLICY_AUDIT_EVENT_FAILURE;
    memcpy(sys_in_raw + 1, pair, sizeof(pair));
    CHECK(secSetSys((PCAUDIT_POLICY_INFORMATION)(sys_in_raw + 1), 2) == TRUE);

    BYTE guids_raw[1 + 2 * sizeof(GUID)];
    memset(guids_raw, 0x5A, sizeof(guids_raw));
    memcpy(guids_raw + 1, &sub_logon, sizeof(GUID));
    memcpy(guids_raw + 1 + sizeof(GUID), &sub_logoff, sizeof(GUID));

    BYTE out_ptr_raw[1 + sizeof(PAUDIT_POLICY_INFORMATION)];
    memset(out_ptr_raw, 0x33, sizeof(out_ptr_raw));
    CHECK(advQuerySys((const GUID *)(guids_raw + 1), 2, (PAUDIT_POLICY_INFORMATION *)(out_ptr_raw + 1)) == TRUE);
    CHECK(out_ptr_raw[0] == 0x33);
    PAUDIT_POLICY_INFORMATION queried_sys = NULL;
    memcpy(&queried_sys, out_ptr_raw + 1, sizeof(queried_sys));
    CHECK(queried_sys != NULL);
    CHECK(guid_eq(&queried_sys[0].AuditSubCategoryGuid, &sub_logon));
    CHECK(queried_sys[0].AuditingInformation == (POLICY_AUDIT_EVENT_SUCCESS | POLICY_AUDIT_EVENT_FAILURE));
    CHECK(guid_eq(&queried_sys[0].AuditCategoryGuid, &cat1_guid));
    CHECK(guid_eq(&queried_sys[1].AuditSubCategoryGuid, &sub_logoff));
    CHECK(queried_sys[1].AuditingInformation == POLICY_AUDIT_EVENT_FAILURE);
    CHECK(guid_eq(&queried_sys[1].AuditCategoryGuid, &cat1_guid));
    secFree(queried_sys);

    /* Atomicity: invalid 2nd entry must not overwrite 1st entry */
    pair[0].AuditingInformation = POLICY_AUDIT_EVENT_NONE;
    pair[1].AuditingInformation = POLICY_AUDIT_EVENT_NONE | POLICY_AUDIT_EVENT_SUCCESS;
    CHECK(advSetSys(pair, 2) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    PAUDIT_POLICY_INFORMATION still_sys = NULL;
    CHECK(secQuerySys(&sub_logon, 1, &still_sys) == TRUE);
    CHECK(still_sys[0].AuditingInformation == (POLICY_AUDIT_EVENT_SUCCESS | POLICY_AUDIT_EVENT_FAILURE));
    advFree(still_sys);

    /* Negative system policy checks */
    PAUDIT_POLICY_INFORMATION sentinel = (PAUDIT_POLICY_INFORMATION)(uintptr_t)0x1234;
    CHECK(secQuerySys(NULL, 1, &sentinel) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(sentinel == (PAUDIT_POLICY_INFORMATION)(uintptr_t)0x1234);
    CHECK(secQuerySys(&sub_logon, 0, &sentinel) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(secQuerySys(&unknown_guid, 1, &sentinel) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(secSetSys(NULL, 1) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);

    /* 3. Per-user policy, enumeration, and effective policy (by SID and by Token) */
    SID_IDENTIFIER_AUTHORITY nt_auth = {SECURITY_NT_AUTHORITY};
    SID_IDENTIFIER_AUTHORITY world_auth = {SECURITY_WORLD_SID_AUTHORITY};
    PSID sid_alice = NULL;
    PSID sid_bob = NULL;
    PSID sid_everyone = NULL;
    CHECK(pAllocSid(&nt_auth, 5, 21, 100, 200, 300, 1001, 0, 0, 0, &sid_alice) == TRUE);
    CHECK(pAllocSid(&nt_auth, 5, 21, 100, 200, 300, 1002, 0, 0, 0, &sid_bob) == TRUE);
    CHECK(pAllocSid(&world_auth, 1, SECURITY_WORLD_RID, 0, 0, 0, 0, 0, 0, 0, &sid_everyone) == TRUE);

    /* Initially no per-user policy exists */
    PPOLICY_AUDIT_SID_ARRAY sid_arr = NULL;
    CHECK(secEnumUser(&sid_arr) == TRUE && sid_arr != NULL);
    CHECK(sid_arr->UsersCount == 0 && sid_arr->UserSidArray == NULL);
    secFree(sid_arr);

    CHECK(secQueryUser(sid_alice, &sub_logon, 1, &sentinel) == FALSE);
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(sentinel == (PAUDIT_POLICY_INFORMATION)(uintptr_t)0x1234);

    /* Set per-user policy for Alice: exclude logon success, include logoff success + exclude logoff failure */
    pair[0].AuditSubCategoryGuid = sub_logon;
    pair[0].AuditingInformation = PER_USER_AUDIT_SUCCESS_EXCLUDE;
    pair[1].AuditSubCategoryGuid = sub_logoff;
    pair[1].AuditingInformation = PER_USER_AUDIT_SUCCESS_INCLUDE | PER_USER_AUDIT_FAILURE_EXCLUDE;
    CHECK(secSetUser(sid_alice, pair, 2) == TRUE);

    /* Reject conflicting include+exclude and NONE+include */
    AUDIT_POLICY_INFORMATION bad_user = {sub_logon, PER_USER_AUDIT_SUCCESS_INCLUDE | PER_USER_AUDIT_SUCCESS_EXCLUDE, {0}};
    CHECK(advSetUser(sid_alice, &bad_user, 1) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    bad_user.AuditingInformation = PER_USER_AUDIT_NONE | PER_USER_AUDIT_FAILURE_INCLUDE;
    CHECK(secSetUser(sid_alice, &bad_user, 1) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);

    /* Query Alice's per-user policy via advapi32 */
    PAUDIT_POLICY_INFORMATION user_q = NULL;
    CHECK(advQueryUser(sid_alice, (const GUID *)(guids_raw + 1), 2, &user_q) == TRUE);
    CHECK(user_q[0].AuditingInformation == PER_USER_AUDIT_SUCCESS_EXCLUDE);
    CHECK(user_q[1].AuditingInformation == (PER_USER_AUDIT_SUCCESS_INCLUDE | PER_USER_AUDIT_FAILURE_EXCLUDE));
    advFree(user_q);

    /* Compute effective policy for Alice (merged) vs Bob (system fallback) */
    PAUDIT_POLICY_INFORMATION eff_alice = NULL;
    CHECK(secEffSid(sid_alice, (const GUID *)(guids_raw + 1), 2, &eff_alice) == TRUE);
    CHECK(eff_alice[0].AuditingInformation == POLICY_AUDIT_EVENT_FAILURE);
    CHECK(eff_alice[1].AuditingInformation == POLICY_AUDIT_EVENT_SUCCESS);
    secFree(eff_alice);

    PAUDIT_POLICY_INFORMATION eff_bob = NULL;
    CHECK(advEffSid(sid_bob, (const GUID *)(guids_raw + 1), 2, &eff_bob) == TRUE);
    CHECK(eff_bob[0].AuditingInformation == (POLICY_AUDIT_EVENT_SUCCESS | POLICY_AUDIT_EVENT_FAILURE));
    CHECK(eff_bob[1].AuditingInformation == POLICY_AUDIT_EVENT_FAILURE);
    advFree(eff_bob);

    /* Enumerate per-user policy SIDs -> contains Alice */
    PPOLICY_AUDIT_SID_ARRAY enum_list = NULL;
    CHECK(advEnumUser(&enum_list) == TRUE && enum_list != NULL);
    CHECK(enum_list->UsersCount == 1 && enum_list->UserSidArray != NULL);
    CHECK(pEqualSid(enum_list->UserSidArray[0], sid_alice) == TRUE);
    advFree(enum_list);

    /* Effective policy by token (process token) with per-user override on current user SID */
    HANDLE proc_tok = NULL;
    CHECK(pOpenProcTok(GetCurrentProcess(), TOKEN_QUERY, &proc_tok) == TRUE && proc_tok != NULL);
    BYTE tok_user_buf[128];
    DWORD tok_len = 0;
    CHECK(pGetTokInfo(proc_tok, TokenUser, tok_user_buf, sizeof(tok_user_buf), &tok_len) == TRUE);
    PSID cur_user_sid = ((TOKEN_USER *)tok_user_buf)->User.Sid;
    CHECK(cur_user_sid != NULL);

    AUDIT_POLICY_INFORMATION tok_override = {sub_logoff, PER_USER_AUDIT_SUCCESS_INCLUDE, {0}};
    CHECK(secSetUser(cur_user_sid, &tok_override, 1) == TRUE);

    PAUDIT_POLICY_INFORMATION eff_tok = NULL;
    CHECK(advEffTok(proc_tok, &sub_logoff, 1, &eff_tok) == TRUE);
    CHECK(eff_tok[0].AuditingInformation == (POLICY_AUDIT_EVENT_SUCCESS | POLICY_AUDIT_EVENT_FAILURE));
    advFree(eff_tok);
    CloseHandle(proc_tok);

    CHECK(advEffTok(NULL, &sub_logoff, 1, &sentinel) == FALSE && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(secEffSid(NULL, &sub_logoff, 1, &sentinel) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    BYTE bad_sid[12] = {2, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0};
    CHECK(secEffSid(bad_sid, &sub_logoff, 1, &sentinel) == FALSE && GetLastError() == ERROR_INVALID_SID);

    /* Clear per-user overrides and verify enumeration empties */
    pair[0].AuditingInformation = PER_USER_AUDIT_NONE;
    pair[1].AuditingInformation = PER_USER_AUDIT_NONE;
    CHECK(secSetUser(sid_alice, pair, 2) == TRUE);
    tok_override.AuditingInformation = PER_USER_AUDIT_NONE;
    CHECK(advSetUser(cur_user_sid, &tok_override, 1) == TRUE);

    PPOLICY_AUDIT_SID_ARRAY empty_list = NULL;
    CHECK(secEnumUser(&empty_list) == TRUE && empty_list->UsersCount == 0);
    secFree(empty_list);
    CHECK(secQueryUser(sid_alice, &sub_logon, 1, &sentinel) == FALSE && GetLastError() == ERROR_FILE_NOT_FOUND);

    /* 4. Audit security descriptor (AuditQuerySecurity / AuditSetSecurity, AuditFree) */
    PSECURITY_DESCRIPTOR default_sd = NULL;
    CHECK(secQuerySec(DACL_SECURITY_INFORMATION, &default_sd) == TRUE && default_sd != NULL);
    CHECK(pValidSD(default_sd) == TRUE);
    BOOL dacl_present = FALSE, dacl_defaulted = FALSE;
    PACL dacl_ptr = NULL;
    CHECK(pGetDacl(default_sd, &dacl_present, &dacl_ptr, &dacl_defaulted) == TRUE);
    CHECK(dacl_present == TRUE && dacl_ptr != NULL && pValidAcl(dacl_ptr) == TRUE);
    secFree(default_sd);

    /* Negative: OWNER_SECURITY_INFORMATION alone is rejected */
    PSECURITY_DESCRIPTOR bad_sd_out = (PSECURITY_DESCRIPTOR)(uintptr_t)0x2468;
    CHECK(secQuerySec(OWNER_SECURITY_INFORMATION, &bad_sd_out) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(bad_sd_out == (PSECURITY_DESCRIPTOR)(uintptr_t)0x2468);
    CHECK(secSetSec(OWNER_SECURITY_INFORMATION, NULL) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(secSetSec(DACL_SECURITY_INFORMATION, NULL) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);

    /* Set custom DACL + SACL via sechost and query back via advapi32 */
    BYTE abs_sd[SECURITY_DESCRIPTOR_MIN_LENGTH];
    CHECK(pInitSD(abs_sd, SECURITY_DESCRIPTOR_REVISION) == TRUE);
    BYTE new_dacl[128];
    CHECK(pInitAcl((PACL)new_dacl, sizeof(new_dacl), ACL_REVISION) == TRUE);
    CHECK(pAddAllowAce((PACL)new_dacl, ACL_REVISION, AUDIT_GENERIC_ALL, sid_everyone) == TRUE);
    BYTE new_sacl[128];
    CHECK(pInitAcl((PACL)new_sacl, sizeof(new_sacl), ACL_REVISION) == TRUE);
    CHECK(pAddAuditAce((PACL)new_sacl, ACL_REVISION, AUDIT_SET_SYSTEM_POLICY, sid_everyone, TRUE, FALSE) == TRUE);
    CHECK(pSetDacl(abs_sd, TRUE, (PACL)new_dacl, FALSE) == TRUE);
    CHECK(pSetSacl(abs_sd, TRUE, (PACL)new_sacl, FALSE) == TRUE);
    CHECK(secSetSec(DACL_SECURITY_INFORMATION | SACL_SECURITY_INFORMATION, abs_sd) == TRUE);

    PSECURITY_DESCRIPTOR updated_sd = NULL;
    CHECK(advQuerySec(DACL_SECURITY_INFORMATION | SACL_SECURITY_INFORMATION, &updated_sd) == TRUE);
    CHECK(updated_sd != NULL && pValidSD(updated_sd) == TRUE);
    BOOL sacl_present = FALSE, sacl_defaulted = FALSE;
    PACL sacl_ptr = NULL;
    CHECK(pGetSacl(updated_sd, &sacl_present, &sacl_ptr, &sacl_defaulted) == TRUE);
    CHECK(sacl_present == TRUE && sacl_ptr != NULL && pValidAcl(sacl_ptr) == TRUE);
    advFree(updated_sd);

    /* Negative: malformed security descriptor rejected */
    BYTE bogus_sd[32];
    memset(bogus_sd, 0xFF, sizeof(bogus_sd));
    CHECK(advSetSec(DACL_SECURITY_INFORMATION, bogus_sd) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_SECURITY_DESCR);

    /* 5. Global SACL (W via sechost + advapi32, A via advapi32, LocalFree ownership) */
    PACL gsacl = (PACL)(uintptr_t)0x5555;
    CHECK(secQuerySaclW(L"File", &gsacl) == TRUE && gsacl == NULL);
    CHECK(advQuerySaclA("Key", &gsacl) == TRUE && gsacl == NULL);

    /* Reject invalid object type names and DACL ACEs */
    CHECK(secQuerySaclW(L"Process", &gsacl) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(advQuerySaclA("Mutant", &gsacl) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(secSetSaclW(NULL, (PACL)new_sacl) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(secSetSaclW(L"File", (PACL)new_dacl) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);

    /* Set "File" global SACL via sechost W, query via advapi32 W & A, free via LocalFree */
    CHECK(secSetSaclW(L"File", (PACL)new_sacl) == TRUE);
    PACL queried_file_sacl = NULL;
    CHECK(advQuerySaclW(L"file", &queried_file_sacl) == TRUE && queried_file_sacl != NULL);
    CHECK(pValidAcl(queried_file_sacl) == TRUE && queried_file_sacl->AceCount == 1);
    CHECK(LocalFree(queried_file_sacl) == NULL);

    PACL queried_file_sacl_a = NULL;
    CHECK(advQuerySaclA("FILE", &queried_file_sacl_a) == TRUE && queried_file_sacl_a != NULL);
    CHECK(pValidAcl(queried_file_sacl_a) == TRUE && queried_file_sacl_a->AceCount == 1);
    CHECK(LocalFree(queried_file_sacl_a) == NULL);

    /* Set "Key" global SACL via advapi32 A, query via sechost W, clear via NULL */
    CHECK(advSetSaclA("Key", (PACL)new_sacl) == TRUE);
    PACL queried_key_sacl = NULL;
    CHECK(secQuerySaclW(L"Key", &queried_key_sacl) == TRUE && queried_key_sacl != NULL);
    CHECK(pValidAcl(queried_key_sacl) == TRUE && queried_key_sacl->AceCount == 1);
    CHECK(LocalFree(queried_key_sacl) == NULL);

    CHECK(secSetSaclW(L"File", NULL) == TRUE);
    CHECK(advSetSaclW(L"Key", NULL) == TRUE);
    CHECK(secQuerySaclW(L"File", &gsacl) == TRUE && gsacl == NULL);
    CHECK(advQuerySaclA("Key", &gsacl) == TRUE && gsacl == NULL);

    /* Clean up remaining test allocations */
    pFreeSid(sid_alice);
    pFreeSid(sid_bob);
    pFreeSid(sid_everyone);
    secFree(logon_subs);
    secFree(cats);

    puts("PASS zero_auditpolicy");
    return 0;
}
