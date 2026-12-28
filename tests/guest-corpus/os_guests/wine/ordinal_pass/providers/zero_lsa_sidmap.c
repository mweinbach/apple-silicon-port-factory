// Dynamic Win64 guest verification for sechost!LsaLookupManageSidNameMapping:
// verifies exact lsalookupi.h ABI (zero-based enum 0..2, 0x400 char limit,
// 0x1000 batch limit, Win64 struct layouts, checked unaligned I/O), real
// SeTcbPrivilege denial (STATUS_PRIVILEGE_NOT_HELD) on valid NT-authority
// 80..111 requests, and zero state mutation across guest lookup APIs.
#undef _WIN32_WINNT
#include "check.h"
#include <ntsecapi.h>
#include <stddef.h>

#define ST_SUCCESS              ((LONG)0x00000000)
#define ST_INVALID_PARAMETER    ((LONG)0xC000000Du)
#define ST_PRIVILEGE_NOT_HELD   ((LONG)0xC0000061u)
#define ST_NONE_MAPPED          ((LONG)0xC0000073u)

// LSA_SID_NAME_MAPPING_OPERATION_TYPE (lsalookupi.h — zero-based enum)
#define TEST_OP_ADD             0u
#define TEST_OP_REMOVE          1u
#define TEST_OP_ADD_MULTIPLE    2u

#define TEST_MAX_NAME_CHARS     0x400u
#define TEST_MAX_BATCH_MAPPINGS 0x1000u

// LSA_SID_NAME_MAPPING_OPERATION_ERROR (lsalookupi.h)
#define TEST_ERR_SUCCESS                 0u
#define TEST_ERR_NON_MAPPING_ERROR       1u
#define TEST_ERR_NAME_COLLISION          2u
#define TEST_ERR_SID_COLLISION           3u
#define TEST_ERR_DOMAIN_NOT_FOUND        4u
#define TEST_ERR_DOMAIN_PREFIX_MISMATCH  5u
#define TEST_ERR_MAPPING_NOT_FOUND       6u

typedef struct _TEST_ADD_INPUT {
    LSA_UNICODE_STRING DomainName;
    LSA_UNICODE_STRING AccountName;
    PSID Sid;
    ULONG Flags;
} TEST_ADD_INPUT;

typedef struct _TEST_REMOVE_INPUT {
    LSA_UNICODE_STRING DomainName;
    LSA_UNICODE_STRING AccountName;
} TEST_REMOVE_INPUT;

typedef struct _TEST_ADD_MULTIPLE_INPUT {
    ULONG Count;
    TEST_ADD_INPUT *Mappings;
} TEST_ADD_MULTIPLE_INPUT;

typedef union _TEST_OP_INPUT {
    TEST_ADD_INPUT AddInput;
    TEST_REMOVE_INPUT RemoveInput;
    TEST_ADD_MULTIPLE_INPUT AddMultipleInput;
} TEST_OP_INPUT;

typedef struct _TEST_OP_OUTPUT {
    ULONG ErrorCode;
} TEST_OP_OUTPUT;

_Static_assert(sizeof(LSA_UNICODE_STRING) == 16, "Win64 LSA_UNICODE_STRING size");
_Static_assert(offsetof(LSA_UNICODE_STRING, Length) == 0, "Length offset");
_Static_assert(offsetof(LSA_UNICODE_STRING, MaximumLength) == 2, "MaximumLength offset");
_Static_assert(offsetof(LSA_UNICODE_STRING, Buffer) == 8, "Buffer offset");
_Static_assert(sizeof(TEST_ADD_INPUT) == 48, "Win64 ADD_INPUT size");
_Static_assert(offsetof(TEST_ADD_INPUT, DomainName) == 0, "ADD DomainName offset");
_Static_assert(offsetof(TEST_ADD_INPUT, AccountName) == 16, "ADD AccountName offset");
_Static_assert(offsetof(TEST_ADD_INPUT, Sid) == 32, "ADD Sid offset");
_Static_assert(offsetof(TEST_ADD_INPUT, Flags) == 40, "ADD Flags offset");
_Static_assert(sizeof(TEST_REMOVE_INPUT) == 32, "Win64 REMOVE_INPUT size");
_Static_assert(offsetof(TEST_REMOVE_INPUT, DomainName) == 0, "REMOVE DomainName offset");
_Static_assert(offsetof(TEST_REMOVE_INPUT, AccountName) == 16, "REMOVE AccountName offset");
_Static_assert(sizeof(TEST_ADD_MULTIPLE_INPUT) == 16, "Win64 ADD_MULTIPLE_INPUT size");
_Static_assert(offsetof(TEST_ADD_MULTIPLE_INPUT, Count) == 0, "ADD_MULTIPLE Count offset");
_Static_assert(offsetof(TEST_ADD_MULTIPLE_INPUT, Mappings) == 8, "ADD_MULTIPLE Mappings offset");
_Static_assert(sizeof(TEST_OP_INPUT) == 48, "Win64 OP_INPUT union size");
_Static_assert(sizeof(TEST_OP_OUTPUT) == 4, "Win64 OP_OUTPUT size");
_Static_assert(offsetof(TEST_OP_OUTPUT, ErrorCode) == 0, "OP_OUTPUT ErrorCode offset");

typedef LONG (WINAPI *manage_sidmap_fn)(ULONG, const void *, TEST_OP_OUTPUT **);
typedef LONG (WINAPI *lsa_open_local_fn)(PLSA_OBJECT_ATTRIBUTES, ACCESS_MASK, PLSA_HANDLE);
typedef LONG (WINAPI *lsa_close_fn)(LSA_HANDLE);
typedef LONG (WINAPI *lsa_free_fn)(PVOID);
typedef LONG (WINAPI *lsa_trans_names_fn)(
    LSA_HANDLE, ULONG, ULONG, PLSA_UNICODE_STRING, PLSA_REFERENCED_DOMAIN_LIST *, PLSA_TRANSLATED_SID2 *);
typedef LONG (WINAPI *lsa_trans_sids_fn)(
    LSA_HANDLE, ULONG, PSID *, PLSA_REFERENCED_DOMAIN_LIST *, PLSA_TRANSLATED_NAME *);
typedef BOOL (WINAPI *lookup_name_local_w_fn)(LPCWSTR, PSID, LPDWORD, LPWSTR, LPDWORD, PSID_NAME_USE);
typedef BOOL (WINAPI *lookup_sid_local_w_fn)(PSID, LPWSTR, LPDWORD, LPWSTR, LPDWORD, PSID_NAME_USE);
typedef BOOL (WINAPI *lookup_name_a_fn)(LPCSTR, LPCSTR, PSID, LPDWORD, LPSTR, LPDWORD, PSID_NAME_USE);
typedef BOOL (WINAPI *lookup_sid_a_fn)(LPCSTR, PSID, LPSTR, LPDWORD, LPSTR, LPDWORD, PSID_NAME_USE);
typedef BOOL (WINAPI *str_to_sid_w_fn)(LPCWSTR, PSID *);
typedef BOOL (WINAPI *open_proc_tok_fn)(HANDLE, DWORD, PHANDLE);
typedef BOOL (WINAPI *dup_tok_ex_fn)(HANDLE, DWORD, LPSECURITY_ATTRIBUTES, SECURITY_IMPERSONATION_LEVEL, TOKEN_TYPE, PHANDLE);
typedef BOOL (WINAPI *lookup_priv_w_fn)(LPCWSTR, LPCWSTR, PLUID);
typedef BOOL (WINAPI *priv_check_fn)(HANDLE, PPRIVILEGE_SET, LPBOOL);
typedef BOOL (WINAPI *impersonate_self_fn)(SECURITY_IMPERSONATION_LEVEL);
typedef BOOL (WINAPI *revert_to_self_fn)(void);

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var)

static LSA_UNICODE_STRING init_ustr_n(const WCHAR *s, size_t chars, BYTE *guarded_buf) {
    LSA_UNICODE_STRING u;
    if (!s || chars == 0) {
        u.Length = 0;
        u.MaximumLength = 0;
        u.Buffer = NULL;
        return u;
    }
    USHORT bytes = (USHORT)(chars * sizeof(WCHAR));
    guarded_buf[0] = 0x5A;
    memcpy(guarded_buf + 1, s, bytes);
    guarded_buf[1 + bytes] = 0x5A;
    u.Length = bytes;
    u.MaximumLength = bytes;
    u.Buffer = (PWSTR)(guarded_buf + 1);
    return u;
}

static LSA_UNICODE_STRING init_ustr(const WCHAR *s, BYTE *guarded_buf) {
    return init_ustr_n(s, s ? wcslen(s) : 0, guarded_buf);
}

static LONG add_odd(
    manage_sidmap_fn fn,
    lsa_free_fn free_fn,
    const WCHAR *dom,
    size_t dom_chars,
    const WCHAR *acc,
    size_t acc_chars,
    PSID sid,
    ULONG flags,
    int *had_out
) {
    static BYTE dom_buf[2200], acc_buf[2200];
    BYTE sid_buf[80];
    TEST_ADD_INPUT add;
    memset(&add, 0, sizeof(add));
    add.DomainName = init_ustr_n(dom, dom_chars, dom_buf);
    add.AccountName = init_ustr_n(acc, acc_chars, acc_buf);
    add.Flags = flags;
    if (sid) {
        BYTE sub = ((const BYTE *)sid)[1];
        size_t sz = (sub <= 15) ? (8u + 4u * (size_t)sub) : 12u;
        sid_buf[0] = 0xA5;
        memcpy(sid_buf + 1, sid, sz);
        sid_buf[1 + sz] = 0xA5;
        add.Sid = (PSID)(sid_buf + 1);
    }

    BYTE in_raw[1 + sizeof(TEST_ADD_INPUT) + 1];
    in_raw[0] = 0x3C;
    memcpy(in_raw + 1, &add, sizeof(add));
    in_raw[1 + sizeof(TEST_ADD_INPUT)] = 0x3C;

    BYTE out_raw[1 + sizeof(TEST_OP_OUTPUT *) + 1];
    memset(out_raw, 0x66, sizeof(out_raw));
    TEST_OP_OUTPUT *sentinel = (TEST_OP_OUTPUT *)(uintptr_t)0x1234;
    memcpy(out_raw + 1, &sentinel, sizeof(sentinel));

    LONG st = fn(TEST_OP_ADD, in_raw + 1, (TEST_OP_OUTPUT **)(out_raw + 1));
    CHECK(in_raw[0] == 0x3C && in_raw[1 + sizeof(TEST_ADD_INPUT)] == 0x3C);
    CHECK(out_raw[0] == 0x66 && out_raw[1 + sizeof(TEST_OP_OUTPUT *)] == 0x66);
    if (dom && dom_chars > 0) {
        CHECK(dom_buf[0] == 0x5A && dom_buf[1 + dom_chars * sizeof(WCHAR)] == 0x5A);
    }
    if (acc && acc_chars > 0) {
        CHECK(acc_buf[0] == 0x5A && acc_buf[1 + acc_chars * sizeof(WCHAR)] == 0x5A);
    }
    TEST_OP_OUTPUT *out_ptr = NULL;
    memcpy(&out_ptr, out_raw + 1, sizeof(out_ptr));
    if (out_ptr) {
        *had_out = 1;
        CHECK(free_fn(out_ptr) == ST_SUCCESS);
    } else {
        *had_out = 0;
    }
    return st;
}

static LONG remove_odd(
    manage_sidmap_fn fn,
    lsa_free_fn free_fn,
    const WCHAR *dom,
    const WCHAR *acc,
    int *had_out
) {
    BYTE dom_buf[128], acc_buf[128];
    TEST_REMOVE_INPUT rem;
    memset(&rem, 0, sizeof(rem));
    rem.DomainName = init_ustr(dom, dom_buf);
    rem.AccountName = init_ustr(acc, acc_buf);

    BYTE in_raw[1 + sizeof(TEST_REMOVE_INPUT) + 1];
    in_raw[0] = 0x7D;
    memcpy(in_raw + 1, &rem, sizeof(rem));
    in_raw[1 + sizeof(TEST_REMOVE_INPUT)] = 0x7D;

    BYTE out_raw[1 + sizeof(TEST_OP_OUTPUT *) + 1];
    memset(out_raw, 0x99, sizeof(out_raw));
    TEST_OP_OUTPUT *sentinel = (TEST_OP_OUTPUT *)(uintptr_t)0x5678;
    memcpy(out_raw + 1, &sentinel, sizeof(sentinel));

    LONG st = fn(TEST_OP_REMOVE, in_raw + 1, (TEST_OP_OUTPUT **)(out_raw + 1));
    CHECK(in_raw[0] == 0x7D && in_raw[1 + sizeof(TEST_REMOVE_INPUT)] == 0x7D);
    CHECK(out_raw[0] == 0x99 && out_raw[1 + sizeof(TEST_OP_OUTPUT *)] == 0x99);
    TEST_OP_OUTPUT *out_ptr = NULL;
    memcpy(&out_ptr, out_raw + 1, sizeof(out_ptr));
    if (out_ptr) {
        *had_out = 1;
        CHECK(free_fn(out_ptr) == ST_SUCCESS);
    } else {
        *had_out = 0;
    }
    return st;
}

int main(void) {
    HMODULE sec = LoadLibraryA("sechost.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(sec && adv && is_port_builtin(sec) && is_port_builtin(adv));

    GET(sec, manage_sidmap_fn, pManage, LsaLookupManageSidNameMapping);
    GET(sec, lsa_open_local_fn, pOpenLocal, LsaLookupOpenLocalPolicy);
    GET(sec, lsa_close_fn, pClose, LsaLookupClose);
    GET(sec, lsa_free_fn, pFree, LsaLookupFreeMemory);
    GET(sec, lsa_trans_names_fn, pTransNames, LsaLookupTranslateNames);
    GET(sec, lsa_trans_sids_fn, pTransSids, LsaLookupTranslateSids);
    GET(sec, lookup_name_local_w_fn, pNameLocalW, LookupAccountNameLocalW);
    GET(sec, lookup_sid_local_w_fn, pSidLocalW, LookupAccountSidLocalW);

    GET(adv, lookup_name_a_fn, pNameA, LookupAccountNameA);
    GET(adv, lookup_sid_a_fn, pSidA, LookupAccountSidA);
    GET(adv, str_to_sid_w_fn, pStrToSidW, ConvertStringSidToSidW);
    GET(adv, open_proc_tok_fn, pOpenProcTok, OpenProcessToken);
    GET(adv, dup_tok_ex_fn, pDupTokEx, DuplicateTokenEx);
    GET(adv, lookup_priv_w_fn, pLookupPrivW, LookupPrivilegeValueW);
    GET(adv, priv_check_fn, pPrivCheck, PrivilegeCheck);
    GET(adv, impersonate_self_fn, pImpSelf, ImpersonateSelf);
    GET(adv, revert_to_self_fn, pRevert, RevertToSelf);

    // 1. Confirm the standard guest token genuinely lacks SeTcbPrivilege (LUID 7).
    LUID tcb_luid = {0, 0};
    CHECK(pLookupPrivW(NULL, L"SeTcbPrivilege", &tcb_luid));
    CHECK(tcb_luid.LowPart == 7u && tcb_luid.HighPart == 0);

    HANDLE proc_tok = NULL, imp_tok = NULL;
    CHECK(pOpenProcTok(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &proc_tok) && proc_tok);
    CHECK(pDupTokEx(proc_tok, TOKEN_QUERY, NULL, SecurityImpersonation, TokenImpersonation, &imp_tok) && imp_tok);
    PRIVILEGE_SET ps;
    memset(&ps, 0, sizeof(ps));
    ps.PrivilegeCount = 1;
    ps.Control = PRIVILEGE_SET_ALL_NECESSARY;
    ps.Privilege[0].Luid = tcb_luid;
    BOOL has_tcb = TRUE;
    CHECK(pPrivCheck(imp_tok, &ps, &has_tcb));
    CHECK(!has_tcb);
    CHECK(CloseHandle(imp_tok));
    CHECK(CloseHandle(proc_tok));

    PSID dom_sid = NULL, acc_sid = NULL, uni_dom_sid = NULL;
    PSID batch_dom_sid = NULL, batch_acc_sid = NULL;
    CHECK(pStrToSidW(L"S-1-5-88-42", &dom_sid));
    CHECK(pStrToSidW(L"S-1-5-88-42-1001", &acc_sid));
    CHECK(pStrToSidW(L"S-1-5-80-1", &uni_dom_sid));
    CHECK(pStrToSidW(L"S-1-5-111-5", &batch_dom_sid));
    CHECK(pStrToSidW(L"S-1-5-111-5-1", &batch_acc_sid));

    int had_out = 0;

    // 2. Negative Win64 ABI checks (zero-based enum 0..2, 0x400 name cap, 0x1000 batch cap).
    TEST_OP_OUTPUT *out_neg = (TEST_OP_OUTPUT *)(uintptr_t)0x5555;
    CHECK(pManage(TEST_OP_ADD, NULL, NULL) == ST_INVALID_PARAMETER);
    CHECK(pManage(TEST_OP_ADD, NULL, &out_neg) == ST_INVALID_PARAMETER && out_neg == NULL);

    BYTE zero_in[48] = {0};
    out_neg = (TEST_OP_OUTPUT *)(uintptr_t)0x5555;
    CHECK(pManage(3u, zero_in, &out_neg) == ST_INVALID_PARAMETER && out_neg == NULL);
    out_neg = (TEST_OP_OUTPUT *)(uintptr_t)0x5555;
    CHECK(pManage(0xFFFFFFFFu, zero_in, &out_neg) == ST_INVALID_PARAMETER && out_neg == NULL);

    CHECK(add_odd(pManage, pFree, L"BadFlagsDom", 11, NULL, 0, dom_sid, 1u, &had_out) == ST_INVALID_PARAMETER && !had_out);
    CHECK(add_odd(pManage, pFree, L"", 0, NULL, 0, dom_sid, 0u, &had_out) == ST_INVALID_PARAMETER && !had_out);
    CHECK(add_odd(pManage, pFree, L"Bad\\Dom", 7, NULL, 0, dom_sid, 0u, &had_out) == ST_INVALID_PARAMETER && !had_out);
    CHECK(add_odd(pManage, pFree, L"NullSidDom", 10, NULL, 0, NULL, 0u, &had_out) == ST_INVALID_PARAMETER && !had_out);

    BYTE bad_rev_sid[12] = {2, 1, 0, 0, 0, 0, 0, 5, 88, 0, 0, 0};
    CHECK(add_odd(pManage, pFree, L"BadRevDom", 9, NULL, 0, (PSID)bad_rev_sid, 0u, &had_out) == ST_INVALID_PARAMETER && !had_out);
    BYTE zero_sub_sid[8] = {1, 0, 0, 0, 0, 0, 0, 5};
    CHECK(add_odd(pManage, pFree, L"ZeroSubDom", 10, NULL, 0, (PSID)zero_sub_sid, 0u, &had_out) == ST_INVALID_PARAMETER && !had_out);

    // Malformed UNICODE_STRING: odd Length and Length > MaximumLength.
    WCHAR odd_chars[4] = L"abc";
    TEST_ADD_INPUT bad_u;
    memset(&bad_u, 0, sizeof(bad_u));
    bad_u.DomainName.Length = 3;
    bad_u.DomainName.MaximumLength = 6;
    bad_u.DomainName.Buffer = odd_chars;
    bad_u.Sid = dom_sid;
    out_neg = (TEST_OP_OUTPUT *)(uintptr_t)0x5555;
    CHECK(pManage(TEST_OP_ADD, &bad_u, &out_neg) == ST_INVALID_PARAMETER && out_neg == NULL);
    bad_u.DomainName.Length = 6;
    bad_u.DomainName.MaximumLength = 4;
    out_neg = (TEST_OP_OUTPUT *)(uintptr_t)0x5555;
    CHECK(pManage(TEST_OP_ADD, &bad_u, &out_neg) == ST_INVALID_PARAMETER && out_neg == NULL);

    // Overlong name (1025 chars > LSA_MAXIMUM_NUMBER_OF_CHARACTERS_IN_NAMES_FOR_SNMC = 0x400).
    static WCHAR long_name[TEST_MAX_NAME_CHARS + 2];
    for (size_t i = 0; i < TEST_MAX_NAME_CHARS + 1; ++i) {
        long_name[i] = L'N';
    }
    long_name[TEST_MAX_NAME_CHARS + 1] = 0;
    CHECK(add_odd(pManage, pFree, long_name, TEST_MAX_NAME_CHARS + 1, NULL, 0, dom_sid, 0u, &had_out) == ST_INVALID_PARAMETER && !had_out);

    // AddMultiple Count == 0 and Count > 0x1000.
    TEST_ADD_MULTIPLE_INPUT bad_m = {0, &bad_u};
    out_neg = (TEST_OP_OUTPUT *)(uintptr_t)0x5555;
    CHECK(pManage(TEST_OP_ADD_MULTIPLE, &bad_m, &out_neg) == ST_INVALID_PARAMETER && out_neg == NULL);
    bad_m.Count = TEST_MAX_BATCH_MAPPINGS + 1u;
    out_neg = (TEST_OP_OUTPUT *)(uintptr_t)0x5555;
    CHECK(pManage(TEST_OP_ADD_MULTIPLE, &bad_m, &out_neg) == ST_INVALID_PARAMETER && out_neg == NULL);

    // 3. Real SeTcbPrivilege denial on valid NT-authority (5), RID 80..111 requests.
    CHECK(add_odd(pManage, pFree, L"GuestVirtDom", 12, NULL, 0, dom_sid, 0u, &had_out) == ST_PRIVILEGE_NOT_HELD && !had_out);
    CHECK(add_odd(pManage, pFree, L"GuestVirtDom", 12, L"WorkerOne", 9, acc_sid, 0u, &had_out) == ST_PRIVILEGE_NOT_HELD && !had_out);

    // Exact 1024-char (0x400) name passes ABI parsing and hits the real privilege gate.
    CHECK(add_odd(pManage, pFree, long_name, TEST_MAX_NAME_CHARS, NULL, 0, dom_sid, 0u, &had_out) == ST_PRIVILEGE_NOT_HELD && !had_out);

    // Valid non-ASCII Unicode domain with lower-boundary RID 80 hits the real privilege gate.
    const WCHAR uni_dom[] = { L'D', L'o', L'm', 0x00E9, 0 };
    CHECK(add_odd(pManage, pFree, uni_dom, 4, NULL, 0, uni_dom_sid, 0u, &had_out) == ST_PRIVILEGE_NOT_HELD && !had_out);

    // Valid AddMultiple (unaligned array with guard bytes, upper-boundary RID 111) denied.
    BYTE bd_buf[64], ba_buf[64];
    TEST_ADD_INPUT batch[2];
    memset(batch, 0, sizeof(batch));
    batch[0].DomainName = init_ustr(L"GuestBatchDom", bd_buf);
    batch[0].Sid = batch_dom_sid;
    batch[1].DomainName = init_ustr(L"GuestBatchDom", bd_buf);
    batch[1].AccountName = init_ustr(L"BatchA", ba_buf);
    batch[1].Sid = batch_acc_sid;

    BYTE batch_raw[1 + sizeof(batch) + 1];
    batch_raw[0] = 0x44;
    memcpy(batch_raw + 1, batch, sizeof(batch));
    batch_raw[1 + sizeof(batch)] = 0x44;
    TEST_ADD_MULTIPLE_INPUT multi = {2u, (TEST_ADD_INPUT *)(batch_raw + 1)};
    TEST_OP_OUTPUT *m_out = (TEST_OP_OUTPUT *)(uintptr_t)0x9999;
    CHECK(pManage(TEST_OP_ADD_MULTIPLE, &multi, &m_out) == ST_PRIVILEGE_NOT_HELD && m_out == NULL);
    CHECK(batch_raw[0] == 0x44 && batch_raw[1 + sizeof(batch)] == 0x44);

    // Valid Remove requests denied without mutating built-in or custom tables.
    CHECK(remove_odd(pManage, pFree, L"GuestVirtDom", NULL, &had_out) == ST_PRIVILEGE_NOT_HELD && !had_out);
    CHECK(remove_odd(pManage, pFree, L"BUILTIN", L"Users", &had_out) == ST_PRIVILEGE_NOT_HELD && !had_out);

    // Self-impersonation without SeTcbPrivilege remains denied.
    CHECK(pImpSelf(SecurityImpersonation));
    CHECK(add_odd(pManage, pFree, L"GuestVirtDom", 12, NULL, 0, dom_sid, 0u, &had_out) == ST_PRIVILEGE_NOT_HELD && !had_out);
    CHECK(pRevert());

    // 4. Confirm zero state mutation across real LookupAccount* and LsaLookup* APIs.
    BYTE got_sid[64];
    WCHAR got_name[64], got_dom[64];
    char a_name[64], a_dom[64];
    DWORD sid_sz, name_sz, dom_sz;
    SID_NAME_USE use = 0;

    sid_sz = sizeof(got_sid); dom_sz = 64;
    CHECK(!pNameLocalW(L"GuestVirtDom", (PSID)got_sid, &sid_sz, got_dom, &dom_sz, &use));
    CHECK(GetLastError() == ERROR_NONE_MAPPED);

    sid_sz = sizeof(got_sid); dom_sz = 64;
    CHECK(!pNameLocalW(L"GuestVirtDom\\WorkerOne", (PSID)got_sid, &sid_sz, got_dom, &dom_sz, &use));
    CHECK(GetLastError() == ERROR_NONE_MAPPED);

    sid_sz = sizeof(got_sid); dom_sz = 64;
    CHECK(!pNameLocalW(L"GuestBatchDom\\BatchA", (PSID)got_sid, &sid_sz, got_dom, &dom_sz, &use));
    CHECK(GetLastError() == ERROR_NONE_MAPPED);

    name_sz = 64; dom_sz = 64;
    CHECK(!pSidLocalW(dom_sid, got_name, &name_sz, got_dom, &dom_sz, &use));
    CHECK(GetLastError() == ERROR_NONE_MAPPED);

    name_sz = 64; dom_sz = 64;
    CHECK(!pSidLocalW(acc_sid, got_name, &name_sz, got_dom, &dom_sz, &use));
    CHECK(GetLastError() == ERROR_NONE_MAPPED);

    name_sz = 64; dom_sz = 64;
    CHECK(!pSidLocalW(uni_dom_sid, got_name, &name_sz, got_dom, &dom_sz, &use));
    CHECK(GetLastError() == ERROR_NONE_MAPPED);

    name_sz = 64; dom_sz = 64;
    CHECK(!pSidLocalW(batch_dom_sid, got_name, &name_sz, got_dom, &dom_sz, &use));
    CHECK(GetLastError() == ERROR_NONE_MAPPED);

    sid_sz = sizeof(got_sid); dom_sz = sizeof(a_dom);
    CHECK(!pNameA(NULL, "GuestVirtDom\\WorkerOne", (PSID)got_sid, &sid_sz, a_dom, &dom_sz, &use));
    CHECK(GetLastError() == ERROR_NONE_MAPPED);

    name_sz = sizeof(a_name); dom_sz = sizeof(a_dom);
    CHECK(!pSidA(NULL, dom_sid, a_name, &name_sz, a_dom, &dom_sz, &use));
    CHECK(GetLastError() == ERROR_NONE_MAPPED);

    // Built-in BUILTIN\Users remains intact after denied Remove attempt.
    sid_sz = sizeof(got_sid); dom_sz = sizeof(a_dom);
    CHECK(pNameA(NULL, "BUILTIN\\Users", (PSID)got_sid, &sid_sz, a_dom, &dom_sz, &use));
    CHECK(strcmp(a_dom, "BUILTIN") == 0 && use == SidTypeAlias);

    // Verify LsaLookupTranslateNames & LsaLookupTranslateSids see zero custom mappings.
    LSA_OBJECT_ATTRIBUTES oa;
    memset(&oa, 0, sizeof(oa));
    oa.Length = sizeof(oa);
    LSA_HANDLE pol = NULL;
    CHECK(pOpenLocal(&oa, 0x0800u, &pol) == ST_SUCCESS && pol != NULL);

    BYTE q_buf[128];
    LSA_UNICODE_STRING q_name = init_ustr(L"GuestVirtDom\\WorkerOne", q_buf);
    PLSA_REFERENCED_DOMAIN_LIST ref_doms = NULL;
    PLSA_TRANSLATED_SID2 trans_sids = NULL;
    CHECK(pTransNames(pol, 0, 1, &q_name, &ref_doms, &trans_sids) == ST_NONE_MAPPED);
    CHECK(ref_doms && trans_sids && ref_doms->Entries == 0);
    CHECK(trans_sids[0].Use == SidTypeUnknown && trans_sids[0].DomainIndex == -1);
    CHECK(pFree(ref_doms) == ST_SUCCESS && pFree(trans_sids) == ST_SUCCESS);

    PSID sid_list[2] = {dom_sid, acc_sid};
    PLSA_TRANSLATED_NAME trans_names = NULL;
    ref_doms = NULL;
    CHECK(pTransSids(pol, 2, sid_list, &ref_doms, &trans_names) == ST_NONE_MAPPED);
    CHECK(ref_doms && trans_names && ref_doms->Entries == 0);
    CHECK(trans_names[0].Use == SidTypeUnknown && trans_names[0].DomainIndex == -1);
    CHECK(trans_names[1].Use == SidTypeUnknown && trans_names[1].DomainIndex == -1);
    CHECK(pFree(ref_doms) == ST_SUCCESS && pFree(trans_names) == ST_SUCCESS);
    CHECK(pClose(pol) == ST_SUCCESS);

    CHECK(LocalFree(dom_sid) == NULL);
    CHECK(LocalFree(acc_sid) == NULL);
    CHECK(LocalFree(uni_dom_sid) == NULL);
    CHECK(LocalFree(batch_dom_sid) == NULL);
    CHECK(LocalFree(batch_acc_sid) == NULL);

    puts("PASS zero_lsa_sidmap");
    return 0;
}
