// Dynamic Win64 guest test for retail-verified guest-local LSA lookup exports:
//   sechost.dll!LsaICLookupNames / advapi32.dll!LsaICLookupNames
//   sechost.dll!LsaICLookupSids  / advapi32.dll!LsaICLookupSids
// (crates/win32-rt/src/misc/sechost/luid187.rs).
// Verifies Win64 10-arg/9-arg ABIs on both sechost.dll and advapi32.dll,
// live guest LSA policy sharing & access-mask gating, cross-DLL LsaFreeMemory /
// LsaLookupFreeMemory interoperability, LsaICLookupNames <-> LsaICLookupSids
// live PSID round-trips, ClientRevision option negotiation, partial/unmapped
// MappedCount & domain retention, counted non-NUL odd-aligned strings/SIDs/
// outputs, overlapping output rejection, LastError preservation, and
// 0x4000-stride PAGE_NOACCESS / PAGE_READONLY guard-page boundaries.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define LOAD(dll, type, var, sym)                               \
    type var = (type)(void *)GetProcAddress((dll), #sym);       \
    CHECK((var) != NULL)

#define Z_STATUS_SUCCESS            ((LONG)0x00000000L)
#define Z_STATUS_SOME_NOT_MAPPED    ((LONG)0x00000107L)
#define Z_STATUS_INVALID_HANDLE     ((LONG)0xC0000008L)
#define Z_STATUS_INVALID_PARAMETER  ((LONG)0xC000000DL)
#define Z_STATUS_ACCESS_DENIED      ((LONG)0xC0000022L)
#define Z_STATUS_NONE_MAPPED        ((LONG)0xC0000073L)
#define Z_STATUS_INVALID_SID        ((LONG)0xC0000078L)
#define Z_STATUS_NOT_SUPPORTED      ((LONG)0xC00000BBL)
#define Z_STATUS_TOO_MANY_NAMES     ((LONG)0xC00000CDL)
#define Z_STATUS_TOO_MANY_SIDS      ((LONG)0xC000017EL)

#define Z_POLICY_VIEW_LOCAL_INFO    0x00000001u
#define Z_POLICY_LOOKUP_NAMES       0x00000800u
#define Z_LSA_LOOKUP_ISOLATED       0x80000000u
#define Z_LSAP_LOOKUP_WKSTA         1u
#define Z_SID_TYPE_DOMAIN           3u
#define Z_SID_TYPE_ALIAS            4u
#define Z_SID_TYPE_WELL_KNOWN_GROUP 5u
#define Z_SID_TYPE_UNKNOWN          8u
#define Z_NO_DOMAIN                 0xFFFFFFFFu
#define Z_PAGE_STRIDE               0x4000u

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    DWORD  Pad;
    WCHAR *Buffer;
} Z_LSA_UNICODE_STRING;

typedef struct {
    ULONG  Length;
    ULONG  Pad0;
    HANDLE RootDirectory;
    void  *ObjectName;
    ULONG  Attributes;
    ULONG  Pad1;
    void  *SecurityDescriptor;
    void  *SecurityQualityOfService;
} Z_LSA_OBJECT_ATTRIBUTES;

typedef struct {
    Z_LSA_UNICODE_STRING Name;
    void *Sid;
} Z_LSA_TRUST_INFORMATION;

typedef struct {
    ULONG Entries;
    ULONG Pad;
    Z_LSA_TRUST_INFORMATION *Domains;
} Z_LSA_REFERENCED_DOMAIN_LIST;

typedef struct {
    ULONG Use;
    ULONG Pad;
    void *Sid;
    LONG  DomainIndex;
    ULONG Flags;
} Z_LSA_TRANSLATED_SID2;

typedef struct {
    ULONG Use;
    ULONG Pad0;
    Z_LSA_UNICODE_STRING Name;
    LONG  DomainIndex;
    ULONG Pad1;
} Z_LSA_TRANSLATED_NAME;

_Static_assert(sizeof(Z_LSA_UNICODE_STRING) == 16, "LSA_UNICODE_STRING size");
_Static_assert(offsetof(Z_LSA_UNICODE_STRING, Buffer) == 8, "LSA_UNICODE_STRING.Buffer");
_Static_assert(sizeof(Z_LSA_OBJECT_ATTRIBUTES) == 48, "LSA_OBJECT_ATTRIBUTES size");
_Static_assert(sizeof(Z_LSA_TRUST_INFORMATION) == 24, "LSA_TRUST_INFORMATION size");
_Static_assert(offsetof(Z_LSA_TRUST_INFORMATION, Sid) == 16, "LSA_TRUST_INFORMATION.Sid");
_Static_assert(sizeof(Z_LSA_REFERENCED_DOMAIN_LIST) == 16, "LSA_REFERENCED_DOMAIN_LIST size");
_Static_assert(offsetof(Z_LSA_REFERENCED_DOMAIN_LIST, Domains) == 8, "Domains offset");
_Static_assert(sizeof(Z_LSA_TRANSLATED_SID2) == 24, "LSA_TRANSLATED_SID2 size");
_Static_assert(offsetof(Z_LSA_TRANSLATED_SID2, Sid) == 8, "LSA_TRANSLATED_SID2.Sid");
_Static_assert(offsetof(Z_LSA_TRANSLATED_SID2, DomainIndex) == 16, "LSA_TRANSLATED_SID2.DomainIndex");
_Static_assert(offsetof(Z_LSA_TRANSLATED_SID2, Flags) == 20, "LSA_TRANSLATED_SID2.Flags");
_Static_assert(sizeof(Z_LSA_TRANSLATED_NAME) == 32, "LSA_TRANSLATED_NAME size");
_Static_assert(offsetof(Z_LSA_TRANSLATED_NAME, Name) == 8, "LSA_TRANSLATED_NAME.Name");
_Static_assert(offsetof(Z_LSA_TRANSLATED_NAME, DomainIndex) == 24, "LSA_TRANSLATED_NAME.DomainIndex");

typedef LONG (WINAPI *fn_LsaOpenPolicy)(
    const Z_LSA_UNICODE_STRING *, const Z_LSA_OBJECT_ATTRIBUTES *, ULONG, HANDLE *);
typedef LONG (WINAPI *fn_LsaLookupOpenLocalPolicy)(
    const Z_LSA_OBJECT_ATTRIBUTES *, ULONG, HANDLE *);
typedef LONG (WINAPI *fn_LsaClose)(HANDLE);
typedef LONG (WINAPI *fn_LsaFreeMemory)(void *);
typedef LONG (WINAPI *fn_LsaLookupNames2)(
    HANDLE, ULONG, ULONG, const void *, void **, void **);
typedef LONG (WINAPI *fn_LsaLookupSids)(
    HANDLE, ULONG, const void *const *, void **, void **);
typedef LONG (WINAPI *fn_LsaICLookupNames)(
    HANDLE, ULONG, ULONG, const void *, void **, void **, ULONG, ULONG, ULONG *, ULONG *);
typedef LONG (WINAPI *fn_LsaICLookupSids)(
    HANDLE, ULONG, const void *const *, void **, void **, ULONG, ULONG, ULONG *, ULONG *);
typedef BOOL (WINAPI *fn_EqualSid)(const void *, const void *);

static const BYTE kSidEveryone[12] = { 1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0 };
static const BYTE kSidSystem[12]   = { 1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0 };
static const BYTE kSidBuiltin[12]  = { 1, 1, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0 };
static const BYTE kSidAdmins[16]   = { 1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 0x02, 0, 0 };
static const BYTE kSidUsers[16]    = { 1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 0x02, 0, 0 };

static uint32_t rd_u32(const BYTE *p) {
    uint32_t v = 0u;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void *rd_ptr(const BYTE *p) {
    void *v = NULL;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_ptr(BYTE *p, const void *v) {
    memcpy(p, &v, sizeof(v));
}

static void wr_u32(BYTE *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static void build_odd_ustr(BYTE *desc_out, BYTE *text_storage, const WCHAR *src) {
    size_t chars = wcslen(src);
    USHORT byte_len = (USHORT)(chars * sizeof(WCHAR));
    text_storage[0] = 0xA5u;
    memcpy(text_storage + 1, src, byte_len);
    // Deliberately non-NUL trailing sentinel to prove counted-length handling.
    text_storage[1 + byte_len] = 0x5Au;
    text_storage[2 + byte_len] = 0x5Au;

    Z_LSA_UNICODE_STRING u;
    memset(&u, 0, sizeof(u));
    u.Length = byte_len;
    u.MaximumLength = byte_len;
    u.Buffer = (WCHAR *)(void *)(text_storage + 1);
    memcpy(desc_out, &u, sizeof(u));
}

static int ustr_eq(const Z_LSA_UNICODE_STRING *u, const WCHAR *want) {
    size_t want_chars = wcslen(want);
    if (u->Length != (USHORT)(want_chars * sizeof(WCHAR))) {
        return 0;
    }
    if (want_chars == 0u) {
        return 1;
    }
    if (u->Buffer == NULL) {
        return 0;
    }
    return memcmp(u->Buffer, want, u->Length) == 0;
}

static int test_provider_pair(
    const char *label,
    HANDLE policy,
    fn_LsaICLookupNames p_ic_names,
    fn_LsaICLookupSids p_ic_sids,
    fn_LsaFreeMemory p_free_a,
    fn_LsaFreeMemory p_free_b,
    fn_LsaLookupNames2 p_ref_names2,
    fn_LsaLookupSids p_ref_sids,
    fn_EqualSid p_equal_sid
) {
    (void)label;

    // 1. All-mapped batch with odd-aligned inputs, non-NUL UTF-16, and odd-aligned outputs.
    BYTE name_descs[65];
    BYTE t0[64], t1[64], t2[64], t3[64];
    memset(name_descs, 0xCC, sizeof(name_descs));
    build_odd_ustr(name_descs + 1 + 0 * 16, t0, L"Everyone");
    build_odd_ustr(name_descs + 1 + 1 * 16, t1, L"NT AUTHORITY\\SYSTEM");
    build_odd_ustr(name_descs + 1 + 2 * 16, t2, L"BUILTIN\\Administrators");
    build_odd_ustr(name_descs + 1 + 3 * 16, t3, L"BUILTIN");

    BYTE out_slots[26];
    memset(out_slots, 0xEE, sizeof(out_slots));
    void **dom_out = (void **)(void *)(out_slots + 1);
    void **sid_out = (void **)(void *)(out_slots + 9);
    ULONG *map_out = (ULONG *)(void *)(out_slots + 17);
    ULONG *rev_out = (ULONG *)(void *)(out_slots + 21);

    SetLastError(0x18701234u);
    CHECK(p_ic_names(
        policy,
        Z_LSA_LOOKUP_ISOLATED,
        4u,
        name_descs + 1,
        dom_out,
        sid_out,
        Z_LSAP_LOOKUP_WKSTA,
        0u,
        map_out,
        rev_out) == Z_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x18701234u);
    CHECK(out_slots[0] == 0xEEu && out_slots[25] == 0xEEu);
    CHECK(rd_u32(out_slots + 17) == 4u);
    CHECK(rd_u32(out_slots + 21) == 2u);

    Z_LSA_REFERENCED_DOMAIN_LIST *doms = (Z_LSA_REFERENCED_DOMAIN_LIST *)rd_ptr(out_slots + 1);
    Z_LSA_TRANSLATED_SID2 *tsids = (Z_LSA_TRANSLATED_SID2 *)rd_ptr(out_slots + 9);
    CHECK(doms != NULL && tsids != NULL);
    CHECK(doms->Entries == 3u && doms->Domains != NULL);

    // Cross-check against LsaLookupNames2.
    void *ref_doms_raw = NULL;
    void *ref_sids_raw = NULL;
    CHECK(p_ref_names2(policy, Z_LSA_LOOKUP_ISOLATED, 4u, name_descs + 1, &ref_doms_raw, &ref_sids_raw) == Z_STATUS_SUCCESS);
    Z_LSA_TRANSLATED_SID2 *ref_tsids = (Z_LSA_TRANSLATED_SID2 *)ref_sids_raw;

    const BYTE *want_sids[4] = { kSidEveryone, kSidSystem, kSidAdmins, kSidBuiltin };
    const ULONG want_uses[4] = {
        Z_SID_TYPE_WELL_KNOWN_GROUP,
        Z_SID_TYPE_WELL_KNOWN_GROUP,
        Z_SID_TYPE_ALIAS,
        Z_SID_TYPE_DOMAIN,
    };
    const void *live_sids[4];
    for (int i = 0; i < 4; ++i) {
        CHECK(tsids[i].Use == want_uses[i]);
        CHECK(tsids[i].Sid != NULL);
        CHECK(tsids[i].Flags == 0u);
        CHECK(tsids[i].DomainIndex >= 0 && (ULONG)tsids[i].DomainIndex < doms->Entries);
        CHECK(p_equal_sid(tsids[i].Sid, want_sids[i]));
        CHECK(p_equal_sid(tsids[i].Sid, ref_tsids[i].Sid));
        live_sids[i] = tsids[i].Sid;
    }
    CHECK(p_free_a(ref_doms_raw) == Z_STATUS_SUCCESS);
    CHECK(p_free_b(ref_sids_raw) == Z_STATUS_SUCCESS);

    // 2. Feed those live returned PSIDs into LsaICLookupSids (odd-aligned PSID* + force-v1).
    BYTE odd_sid_ptrs[34];
    memset(odd_sid_ptrs, 0xBB, sizeof(odd_sid_ptrs));
    for (int i = 0; i < 4; ++i) {
        wr_ptr(odd_sid_ptrs + 1 + i * 8, live_sids[i]);
    }
    void *sdoms_raw = NULL;
    void *snames_raw = NULL;
    ULONG smapped = 99u;
    ULONG srev = 99u;
    CHECK(p_ic_sids(
        policy,
        4u,
        (const void *const *)(const void *)(odd_sid_ptrs + 1),
        &sdoms_raw,
        &snames_raw,
        Z_LSAP_LOOKUP_WKSTA,
        2u, // force-v1 -> ClientRevision == 1
        &smapped,
        &srev) == Z_STATUS_SUCCESS);
    CHECK(smapped == 4u && srev == 1u);
    CHECK(odd_sid_ptrs[0] == 0xBBu && odd_sid_ptrs[33] == 0xBBu);

    Z_LSA_REFERENCED_DOMAIN_LIST *sdoms = (Z_LSA_REFERENCED_DOMAIN_LIST *)sdoms_raw;
    Z_LSA_TRANSLATED_NAME *snames = (Z_LSA_TRANSLATED_NAME *)snames_raw;
    CHECK(sdoms != NULL && snames != NULL && sdoms->Entries == 3u);

    void *ref_sdoms_raw = NULL;
    void *ref_snames_raw = NULL;
    CHECK(p_ref_sids(policy, 4u, live_sids, &ref_sdoms_raw, &ref_snames_raw) == Z_STATUS_SUCCESS);
    Z_LSA_TRANSLATED_NAME *ref_snames = (Z_LSA_TRANSLATED_NAME *)ref_snames_raw;

    const WCHAR *want_names[4] = { L"Everyone", L"SYSTEM", L"Administrators", L"BUILTIN" };
    for (int i = 0; i < 4; ++i) {
        CHECK(snames[i].Use == want_uses[i]);
        CHECK(snames[i].DomainIndex >= 0 && (ULONG)snames[i].DomainIndex < sdoms->Entries);
        CHECK(ustr_eq(&snames[i].Name, want_names[i]));
        CHECK(snames[i].Name.Length == ref_snames[i].Name.Length);
    }

    // Cross-DLL free & double-free rejection.
    CHECK(p_free_b(doms) == Z_STATUS_SUCCESS);
    CHECK(p_free_a(doms) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_free_a(tsids) == Z_STATUS_SUCCESS);
    CHECK(p_free_a(sdoms_raw) == Z_STATUS_SUCCESS);
    CHECK(p_free_b(snames_raw) == Z_STATUS_SUCCESS);
    CHECK(p_free_b(ref_sdoms_raw) == Z_STATUS_SUCCESS);
    CHECK(p_free_a(ref_snames_raw) == Z_STATUS_SUCCESS);

    // 3. Force-v1 (Options=2 -> rev=1), v2 (Options=1/4/5 -> rev=2), and NULL ClientRevision.
    void *d1 = NULL;
    void *s1 = NULL;
    ULONG m1 = 0u;
    ULONG r1 = 0u;
    CHECK(p_ic_names(policy, 0u, 1u, name_descs + 1, &d1, &s1, 1u, 2u, &m1, &r1) == Z_STATUS_SUCCESS);
    CHECK(m1 == 1u && r1 == 1u);
    CHECK(p_equal_sid(((Z_LSA_TRANSLATED_SID2 *)s1)[0].Sid, kSidEveryone));
    CHECK(p_free_a(d1) == Z_STATUS_SUCCESS && p_free_b(s1) == Z_STATUS_SUCCESS);

    CHECK(p_ic_names(policy, 0u, 1u, name_descs + 1, &d1, &s1, 1u, 5u, &m1, &r1) == Z_STATUS_SUCCESS);
    CHECK(m1 == 1u && r1 == 2u);
    CHECK(p_free_a(d1) == Z_STATUS_SUCCESS && p_free_b(s1) == Z_STATUS_SUCCESS);

    CHECK(p_ic_names(policy, 0u, 1u, name_descs + 1, &d1, &s1, 1u, 0u, &m1, NULL) == Z_STATUS_SUCCESS);
    CHECK(m1 == 1u);
    CHECK(p_free_a(d1) == Z_STATUS_SUCCESS && p_free_b(s1) == Z_STATUS_SUCCESS);

    // 4. Partial (STATUS_SOME_NOT_MAPPED) & unmapped (STATUS_NONE_MAPPED) batches.
    BYTE mix_descs[64];
    BYTE mt0[64], mt1[64], mt2[64], mt3[64];
    build_odd_ustr(mix_descs + 0 * 16, mt0, L"LOCAL SERVICE");
    build_odd_ustr(mix_descs + 1 * 16, mt1, L"LOCAL SERVIC");
    build_odd_ustr(mix_descs + 2 * 16, mt2, L"NT AUTHORITY\\LocalService");
    build_odd_ustr(mix_descs + 3 * 16, mt3, L"BUILTIN\\Users");

    CHECK(p_ic_names(policy, 0u, 4u, mix_descs, &d1, &s1, 1u, 0u, &m1, &r1) == Z_STATUS_SOME_NOT_MAPPED);
    CHECK(m1 == 3u && r1 == 2u);
    Z_LSA_REFERENCED_DOMAIN_LIST *mdoms = (Z_LSA_REFERENCED_DOMAIN_LIST *)d1;
    Z_LSA_TRANSLATED_SID2 *msids = (Z_LSA_TRANSLATED_SID2 *)s1;
    CHECK(mdoms->Entries == 2u);
    CHECK(msids[1].Use == Z_SID_TYPE_UNKNOWN && msids[1].Sid == NULL && (ULONG)msids[1].DomainIndex == Z_NO_DOMAIN);
    CHECK(msids[3].Use == Z_SID_TYPE_ALIAS && msids[3].Sid != NULL && msids[3].DomainIndex == 1);
    CHECK(p_equal_sid(msids[3].Sid, kSidUsers));
    CHECK(p_free_a(d1) == Z_STATUS_SUCCESS && p_free_b(s1) == Z_STATUS_SUCCESS);

    m1 = 55u;
    CHECK(p_ic_names(policy, 0u, 1u, mix_descs + 16, &d1, &s1, 1u, 0u, &m1, NULL) == Z_STATUS_NONE_MAPPED);
    CHECK(m1 == 0u && ((Z_LSA_REFERENCED_DOMAIN_LIST *)d1)->Entries == 0u);
    CHECK(((Z_LSA_TRANSLATED_SID2 *)s1)[0].Use == Z_SID_TYPE_UNKNOWN);
    CHECK(p_free_a(d1) == Z_STATUS_SUCCESS && p_free_b(s1) == Z_STATUS_SUCCESS);

    // Partial & unmapped SIDs with odd-aligned SID byte buffer.
    BYTE odd_unmapped_sid[17];
    odd_unmapped_sid[0] = 0x77u;
    memcpy(odd_unmapped_sid + 1, kSidUsers, sizeof(kSidUsers));
    wr_u32(odd_unmapped_sid + 1 + 12, 77777u);
    const BYTE outside_sid[16] = { 1, 2, 0, 0, 0, 0, 4, 210, 1, 0, 0, 0, 2, 0, 0, 0 };
    const void *mix_sids[4] = { kSidEveryone, kSidUsers, odd_unmapped_sid + 1, outside_sid };

    CHECK(p_ic_sids(policy, 4u, mix_sids, &d1, &s1, 1u, 0u, &m1, &r1) == Z_STATUS_SOME_NOT_MAPPED);
    CHECK(m1 == 2u && r1 == 2u);
    Z_LSA_TRANSLATED_NAME *mnames = (Z_LSA_TRANSLATED_NAME *)s1;
    CHECK(mnames[2].Use == Z_SID_TYPE_UNKNOWN && ustr_eq(&mnames[2].Name, L"77777"));
    CHECK(mnames[3].Use == Z_SID_TYPE_UNKNOWN && ustr_eq(&mnames[3].Name, L"S-1-1234-1-2"));
    CHECK((ULONG)mnames[3].DomainIndex == Z_NO_DOMAIN);
    CHECK(p_free_a(d1) == Z_STATUS_SUCCESS && p_free_b(s1) == Z_STATUS_SUCCESS);

    m1 = 44u;
    CHECK(p_ic_sids(policy, 1u, &mix_sids[3], &d1, &s1, 1u, 0u, &m1, NULL) == Z_STATUS_NONE_MAPPED);
    CHECK(m1 == 0u && ((Z_LSA_REFERENCED_DOMAIN_LIST *)d1)->Entries == 0u);
    CHECK(p_free_a(d1) == Z_STATUS_SUCCESS && p_free_b(s1) == Z_STATUS_SUCCESS);

    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE sechost = LoadLibraryW(L"sechost.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    CHECK(sechost != NULL && advapi != NULL && sechost != advapi);
    CHECK(is_port_builtin(sechost) && is_port_builtin(advapi));

    LOAD(sechost, fn_LsaICLookupNames, p_sec_ic_names, LsaICLookupNames);
    LOAD(sechost, fn_LsaICLookupSids, p_sec_ic_sids, LsaICLookupSids);
    LOAD(advapi, fn_LsaICLookupNames, p_adv_ic_names, LsaICLookupNames);
    LOAD(advapi, fn_LsaICLookupSids, p_adv_ic_sids, LsaICLookupSids);

    LOAD(sechost, fn_LsaLookupOpenLocalPolicy, p_open_local, LsaLookupOpenLocalPolicy);
    LOAD(sechost, fn_LsaClose, p_lookup_close, LsaLookupClose);
    LOAD(sechost, fn_LsaFreeMemory, p_lookup_free, LsaLookupFreeMemory);
    LOAD(advapi, fn_LsaOpenPolicy, p_open_policy, LsaOpenPolicy);
    LOAD(advapi, fn_LsaClose, p_lsa_close, LsaClose);
    LOAD(advapi, fn_LsaFreeMemory, p_lsa_free, LsaFreeMemory);
    LOAD(advapi, fn_LsaLookupNames2, p_ref_names2, LsaLookupNames2);
    LOAD(advapi, fn_LsaLookupSids, p_ref_sids, LsaLookupSids);
    LOAD(advapi, fn_EqualSid, p_equal_sid, EqualSid);

    Z_LSA_OBJECT_ATTRIBUTES oa;
    memset(&oa, 0, sizeof(oa));
    oa.Length = sizeof(oa);

    HANDLE pol_sec = NULL;
    HANDLE pol_adv = NULL;
    HANDLE pol_limited = NULL;
    HANDLE pol_closed_by_adv = NULL;
    HANDLE pol_closed_by_sec = NULL;
    CHECK(p_open_local(&oa, Z_POLICY_LOOKUP_NAMES, &pol_sec) == Z_STATUS_SUCCESS && pol_sec != NULL);
    CHECK(p_open_policy(NULL, &oa, Z_POLICY_LOOKUP_NAMES, &pol_adv) == Z_STATUS_SUCCESS && pol_adv != NULL);
    CHECK(p_open_policy(NULL, &oa, Z_POLICY_VIEW_LOCAL_INFO, &pol_limited) == Z_STATUS_SUCCESS && pol_limited != NULL);
    CHECK(p_open_local(&oa, Z_POLICY_LOOKUP_NAMES, &pol_closed_by_adv) == Z_STATUS_SUCCESS);
    CHECK(p_lsa_close(pol_closed_by_adv) == Z_STATUS_SUCCESS);
    CHECK(p_open_policy(NULL, &oa, Z_POLICY_LOOKUP_NAMES, &pol_closed_by_sec) == Z_STATUS_SUCCESS);
    CHECK(p_lookup_close(pol_closed_by_sec) == Z_STATUS_SUCCESS);

    // Run full positive suite across both sechost.dll and advapi32.dll with cross-DLL policies & frees.
    CHECK(test_provider_pair(
        "sechost", pol_adv, p_sec_ic_names, p_sec_ic_sids,
        p_lookup_free, p_lsa_free, p_ref_names2, p_ref_sids, p_equal_sid) == 0);
    CHECK(test_provider_pair(
        "advapi32", pol_sec, p_adv_ic_names, p_adv_ic_sids,
        p_lsa_free, p_lookup_free, p_ref_names2, p_ref_sids, p_equal_sid) == 0);

    // Negative / retail ordering / boundary / security regressions.
    BYTE ok_desc[16];
    BYTE ok_text[32];
    build_odd_ustr(ok_desc, ok_text, L"Everyone");
    const void *ok_sid = kSidEveryone;

    void *d = (void *)(uintptr_t)0x1111u;
    void *s = (void *)(uintptr_t)0x2222u;
    ULONG mapped = 0x3333u;
    ULONG rev = 0x4444u;

    SetLastError(0x56781870u);

    // NULL handle: LsaICLookupNames zeroes d/s and preserves rev; LsaICLookupSids sets rev=2 and preserves d/s.
    CHECK(p_sec_ic_names(NULL, 0u, 1u, ok_desc, &d, &s, 1u, 0u, &mapped, &rev) == Z_STATUS_INVALID_HANDLE);
    CHECK(d == NULL && s == NULL && mapped == 0x3333u && rev == 0x4444u);

    d = (void *)(uintptr_t)0x1111u;
    s = (void *)(uintptr_t)0x2222u;
    rev = 0x4444u;
    CHECK(p_adv_ic_sids(NULL, 1u, &ok_sid, &d, &s, 1u, 0u, &mapped, &rev) == Z_STATUS_INVALID_HANDLE);
    CHECK(d == (void *)(uintptr_t)0x1111u && s == (void *)(uintptr_t)0x2222u && rev == 2u);

    // Cross-DLL closed handles & missing POLICY_LOOKUP_NAMES access right.
    CHECK(p_sec_ic_names(pol_closed_by_adv, 0u, 1u, ok_desc, &d, &s, 1u, 0u, &mapped, &rev) == Z_STATUS_INVALID_HANDLE);
    CHECK(p_adv_ic_sids(pol_closed_by_sec, 1u, &ok_sid, &d, &s, 1u, 0u, &mapped, &rev) == Z_STATUS_INVALID_HANDLE);
    CHECK(p_sec_ic_names(pol_limited, 0u, 1u, ok_desc, &d, &s, 1u, 0u, &mapped, &rev) == Z_STATUS_ACCESS_DENIED);
    CHECK(p_adv_ic_sids(pol_limited, 1u, &ok_sid, &d, &s, 1u, 0u, &mapped, &rev) == Z_STATUS_ACCESS_DENIED);

    // Count bounds, LookupLevel != 1, unsupported Flags and nonlocal Options.
    CHECK(p_adv_ic_names(pol_adv, 0u, 0u, ok_desc, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_sec_ic_names(pol_sec, 0u, 1001u, ok_desc, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_TOO_MANY_NAMES);
    CHECK(p_adv_ic_names(pol_adv, 1u, 1u, ok_desc, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_sec_ic_names(pol_sec, 0u, 1u, ok_desc, &d, &s, 0u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_sec_ic_names(pol_sec, 0u, 1u, ok_desc, &d, &s, 2u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_adv_ic_names(pol_adv, 0u, 1u, ok_desc, &d, &s, 1u, 0x80000000u, &mapped, NULL) == Z_STATUS_NOT_SUPPORTED);

    d = (void *)(uintptr_t)0x5555u;
    s = (void *)(uintptr_t)0x6666u;
    CHECK(p_sec_ic_sids(pol_sec, 0u, &ok_sid, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_adv_ic_sids(pol_adv, 20481u, &ok_sid, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_TOO_MANY_SIDS);
    CHECK(p_sec_ic_sids(pol_sec, 1u, &ok_sid, &d, &s, 2u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(d == (void *)(uintptr_t)0x5555u && s == (void *)(uintptr_t)0x6666u);
    CHECK(p_adv_ic_sids(pol_adv, 1u, &ok_sid, &d, &s, 1u, 0x40000000u, &mapped, NULL) == Z_STATUS_NOT_SUPPORTED);

    // NULL required outputs & exact / partial overlapping outputs do not touch sentinels.
    BYTE overlap[16];
    memset(overlap, 0x99, sizeof(overlap));
    CHECK(p_sec_ic_names(pol_sec, 0u, 1u, ok_desc, NULL, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_sec_ic_names(pol_sec, 0u, 1u, ok_desc, &d, NULL, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_sec_ic_names(pol_sec, 0u, 1u, ok_desc, &d, &s, 1u, 0u, NULL, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_sec_ic_names(
        pol_sec, 0u, 1u, ok_desc,
        (void **)(void *)overlap, (void **)(void *)(overlap + 4),
        1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_adv_ic_sids(
        pol_adv, 1u, &ok_sid,
        (void **)(void *)overlap, (void **)(void *)(overlap + 8),
        1u, 0u, (ULONG *)(void *)(overlap + 12), NULL) == Z_STATUS_INVALID_PARAMETER);
    for (int i = 0; i < 16; ++i) {
        CHECK(overlap[i] == 0x99u);
    }

    // Malformed UNICODE_STRING (odd Length, Length > MaximumLength, NULL Buffer, unpaired surrogate) & bad SIDs.
    Z_LSA_UNICODE_STRING bad_u;
    memset(&bad_u, 0, sizeof(bad_u));
    bad_u.Length = 3u;
    bad_u.MaximumLength = 4u;
    bad_u.Buffer = (WCHAR *)(void *)(ok_text + 1);
    CHECK(p_sec_ic_names(pol_sec, 0u, 1u, &bad_u, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);

    bad_u.Length = 6u;
    bad_u.MaximumLength = 4u;
    CHECK(p_adv_ic_names(pol_adv, 0u, 1u, &bad_u, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);

    bad_u.Length = 4u;
    bad_u.MaximumLength = 4u;
    bad_u.Buffer = NULL;
    CHECK(p_sec_ic_names(pol_sec, 0u, 1u, &bad_u, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);

    WCHAR bad_surr[2] = { 0xD800u, 0u };
    bad_u.Length = 2u;
    bad_u.MaximumLength = 2u;
    bad_u.Buffer = bad_surr;
    CHECK(p_adv_ic_names(pol_adv, 0u, 1u, &bad_u, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);

    const void *null_sid = NULL;
    const BYTE bad_rev_sid[12] = { 2, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0 };
    const BYTE bad_cnt_sid[8]  = { 1, 16, 0, 0, 0, 0, 0, 5 };
    const void *p_bad_rev = bad_rev_sid;
    const void *p_bad_cnt = bad_cnt_sid;
    CHECK(p_sec_ic_sids(pol_sec, 1u, &null_sid, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_SID);
    CHECK(p_adv_ic_sids(pol_adv, 1u, &p_bad_rev, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_SID);
    CHECK(p_sec_ic_sids(pol_sec, 1u, &p_bad_cnt, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_SID);

    CHECK(GetLastError() == 0x56781870u);
    // 0x4000-stride guard pages ([PAGE_READWRITE | PAGE_NOACCESS] then PAGE_READONLY).
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, Z_PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    BYTE *guard = pages + Z_PAGE_STRIDE;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(guard, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // Exact boundary fit right before PAGE_NOACCESS succeeds for both name & SID buffers.
    const WCHAR *everyone_w = L"Everyone";
    USHORT everyone_bytes = (USHORT)(wcslen(everyone_w) * sizeof(WCHAR));
    BYTE *name_at_edge = guard - everyone_bytes;
    memcpy(name_at_edge, everyone_w, everyone_bytes);
    Z_LSA_UNICODE_STRING edge_u;
    memset(&edge_u, 0, sizeof(edge_u));
    edge_u.Length = everyone_bytes;
    edge_u.MaximumLength = everyone_bytes;
    edge_u.Buffer = (WCHAR *)(void *)name_at_edge;
    BYTE *desc_at_edge = name_at_edge - sizeof(edge_u);
    memcpy(desc_at_edge, &edge_u, sizeof(edge_u));

    void *ed = NULL;
    void *es = NULL;
    ULONG em = 0u;
    CHECK(p_sec_ic_names(pol_sec, 0u, 1u, desc_at_edge, &ed, &es, 1u, 0u, &em, NULL) == Z_STATUS_SUCCESS);
    CHECK(em == 1u && p_equal_sid(((Z_LSA_TRANSLATED_SID2 *)es)[0].Sid, kSidEveryone));
    CHECK(p_lookup_free(ed) == Z_STATUS_SUCCESS && p_lsa_free(es) == Z_STATUS_SUCCESS);

    BYTE *sid_at_edge = guard - sizeof(kSidEveryone);
    memcpy(sid_at_edge, kSidEveryone, sizeof(kSidEveryone));
    const void *edge_sid_ptr = sid_at_edge;
    CHECK(p_adv_ic_sids(pol_adv, 1u, &edge_sid_ptr, &ed, &es, 1u, 0u, &em, NULL) == Z_STATUS_SUCCESS);
    CHECK(em == 1u && ustr_eq(&((Z_LSA_TRANSLATED_NAME *)es)[0].Name, L"Everyone"));
    CHECK(p_lsa_free(ed) == Z_STATUS_SUCCESS && p_lookup_free(es) == Z_STATUS_SUCCESS);

    // Straddling PAGE_NOACCESS fails safely without faulting.
    edge_u.Buffer = (WCHAR *)(void *)(guard - 2u);
    edge_u.Length = 4u;
    edge_u.MaximumLength = 4u;
    CHECK(p_sec_ic_names(pol_sec, 0u, 1u, &edge_u, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_adv_ic_names(pol_adv, 0u, 1u, guard - 8u, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_sec_ic_names(pol_sec, 0u, 1u, ok_desc, (void **)(void *)(guard - 4u), &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);

    const void *straddle_sid = guard - 8u;
    memcpy(guard - 8u, kSidEveryone, 8u);
    CHECK(p_adv_ic_sids(pol_adv, 1u, &straddle_sid, &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_SID);
    CHECK(p_sec_ic_sids(pol_sec, 1u, (const void *const *)(const void *)(guard - 4u), &d, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_adv_ic_sids(pol_adv, 1u, &ok_sid, &d, &s, 1u, 0u, (ULONG *)(void *)(guard - 2u), NULL) == Z_STATUS_INVALID_PARAMETER);

    // PAGE_READONLY output page rejected cleanly.
    CHECK(VirtualProtect(guard, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot));
    SetLastError(0x56781870u);
    CHECK(p_sec_ic_names(pol_sec, 0u, 1u, ok_desc, (void **)(void *)guard, &s, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(p_adv_ic_sids(pol_adv, 1u, &ok_sid, &d, (void **)(void *)guard, 1u, 0u, &mapped, NULL) == Z_STATUS_INVALID_PARAMETER);

    CHECK(GetLastError() == 0x56781870u);

    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(p_lsa_close(pol_limited) == Z_STATUS_SUCCESS);
    CHECK(p_lsa_close(pol_adv) == Z_STATUS_SUCCESS);
    CHECK(p_lookup_close(pol_sec) == Z_STATUS_SUCCESS);

    puts("PASS zero_luid187");
    return 0;
}
