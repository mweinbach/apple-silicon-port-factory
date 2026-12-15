// Verified Win64 dynamic guest test for local nonsecret CREDENTIAL_TARGET_INFORMATIONW
// metadata serialization in sspicli.dll:
//   NTSTATUS WINAPI CredMarshalTargetInfo(
//       PCREDENTIAL_TARGET_INFORMATIONW InTargetInfo, PUSHORT *Buffer, PULONG BufferSize)
//   NTSTATUS WINAPI CredUnmarshalTargetInfo(
//       LPCWSTR TargetName, ULONG TargetNameLength,
//       PCREDENTIAL_TARGET_INFORMATIONW *TargetInfo, PULONG TargetInfoSize)
//
// Retail AMD64 reference: sspicli.dll 10.0.26100.712 (ImageBase 0x180000000):
//   - CredMarshalTargetInfo (RVA 0x158e0): builds 0x1c-byte header {Magic=0x91856535,
//     Flags, CredTypeCount, 7 USHORT string byte lengths, USHORT pad=0}, encodes header,
//     CredTypes (CredTypeCount*4 bytes), raw UTF-16LE string bytes (no NULs), and 4-byte
//     total_bytes trailer (0x0c encoded bytes) into LocalAlloc(0, total_bytes + 2) with
//     trailing UTF-16 NUL; *BufferSize receives total_bytes (excluding trailing NUL).
//   - Helpers: 0x14584 (encoded byte count: (n/3)*4 + (r ? r+1 : 0) WCHARs * 2),
//     0x1295c / 0x12a2c (LSB-first 6-bit encoding over A-Za-z0-9#-, no '=' padding),
//     0xe560 / 0xe6b4 (matching LSB-first decoder over A-Za-z0-9#-).
//   - CredUnmarshalTargetInfo (RVA 0xdf60): TargetNameLength is in bytes (> 0x0c, even,
//     no wrap); decodes 4-byte trailer at end - 0x0c (marshaled_size <= TargetNameLength),
//     decodes 0x1c header at end - marshaled_size (Magic == 0x91856535, CredTypeCount <= 0x3ef).
//     With TargetInfo != NULL: checks CredTypeCount*4 + sum(str_lens) + 0x56 <= 0x1a4e,
//     allocates single LocalAlloc block, decodes CredTypes & copies even-length strings
//     with NUL terminators (0-length -> NULL), verifies exact cursor == end - 0x0c.
//     With TargetInfo == NULL: skips encoded CredTypes size and validates string spans
//     and exact cursor == end - 0x0c without allocating. Both outputs are optional and
//     untouched on failure; neither API modifies Win32 LastError on success or failure.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define Z_STATUS_SUCCESS           ((LONG)0x00000000L)
#define Z_STATUS_INVALID_PARAMETER ((LONG)0xC000000DL)
#define Z_PAGE_STRIDE              0x4000u
#define Z_MAX_CRED_TYPES           0x3EFu   /* 1007 */
#define Z_MAX_ALLOC_BYTES          0x1A4Eu  /* 6734 = 0x56 + 0x19F8 */

typedef struct {
    LPWSTR  TargetName;
    LPWSTR  NetbiosServerName;
    LPWSTR  DnsServerName;
    LPWSTR  NetbiosDomainName;
    LPWSTR  DnsDomainName;
    LPWSTR  DnsTreeName;
    LPWSTR  PackageName;
    ULONG   Flags;
    ULONG   CredTypeCount;
    LPDWORD CredTypes;
} Z_CREDENTIAL_TARGET_INFORMATIONW;

_Static_assert(sizeof(Z_CREDENTIAL_TARGET_INFORMATIONW) == 0x48, "struct size");
_Static_assert(offsetof(Z_CREDENTIAL_TARGET_INFORMATIONW, TargetName) == 0x00, "TargetName");
_Static_assert(offsetof(Z_CREDENTIAL_TARGET_INFORMATIONW, NetbiosServerName) == 0x08, "NetbiosServerName");
_Static_assert(offsetof(Z_CREDENTIAL_TARGET_INFORMATIONW, DnsServerName) == 0x10, "DnsServerName");
_Static_assert(offsetof(Z_CREDENTIAL_TARGET_INFORMATIONW, NetbiosDomainName) == 0x18, "NetbiosDomainName");
_Static_assert(offsetof(Z_CREDENTIAL_TARGET_INFORMATIONW, DnsDomainName) == 0x20, "DnsDomainName");
_Static_assert(offsetof(Z_CREDENTIAL_TARGET_INFORMATIONW, DnsTreeName) == 0x28, "DnsTreeName");
_Static_assert(offsetof(Z_CREDENTIAL_TARGET_INFORMATIONW, PackageName) == 0x30, "PackageName");
_Static_assert(offsetof(Z_CREDENTIAL_TARGET_INFORMATIONW, Flags) == 0x38, "Flags");
_Static_assert(offsetof(Z_CREDENTIAL_TARGET_INFORMATIONW, CredTypeCount) == 0x3C, "CredTypeCount");
_Static_assert(offsetof(Z_CREDENTIAL_TARGET_INFORMATIONW, CredTypes) == 0x40, "CredTypes");

typedef LONG (WINAPI *PFN_CredMarshalTargetInfo)(
    const Z_CREDENTIAL_TARGET_INFORMATIONW *, USHORT **, ULONG *);
typedef LONG (WINAPI *PFN_CredUnmarshalTargetInfo)(
    const WCHAR *, ULONG, Z_CREDENTIAL_TARGET_INFORMATIONW **, ULONG *);

/* Independently derived retail wire literals (sspicli.dll 26100.712). */
/* Minimal: all NULL strings, Flags=0, CredTypeCount=0 -> 88 bytes (44 WCHARs). */
static const WCHAR kFixMinimal[] =
    L"1UWhRCAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAYBAAAA";

/* Rem-1 partial group in CredTypes (4 bytes -> 6 WCHARs "#ev-#D"), sparse strings + L"" -> NULL. */
static const WCHAR kFixRem1[] =
    L"1UWhROAAAAQAAAAAIAAAAoAAAAAAAoAAIAAAAA#ev-#Dtgt1node1tree1pkg1ICAAAA";

/* Rem-2 partial group in CredTypes (8 bytes -> 11 WCHARs "EMgAB47P#-P"), all 7 strings + non-ASCII BMP. */
static const WCHAR kFixRem2Full[] =
    L"1UWhReAAAAoAAAAASAgCAwAAKAACAwAAMAAAAAEMgAB47P#-P"
    L"local_tgtbox_anode_bgrp_cns_dtree_epkg_\x00E9\x03A9" L"ADAAAA";

/* Rem-0 full groups in CredTypes (12 bytes -> 16 WCHARs), Flags=1, TargetName+PackageName. */
static const WCHAR kFixRem0[] =
    L"1UWhRGAAAAwAAAAAEAAAAAAAAAAAAAAAEAAAAABAAAAIAAAAQBA47Pt3p3ACAAAA";

/* Malformed literal wire fixtures derived from retail 0xdf60 validation checks. */
static const WCHAR kBadMagic[] =
    L"0UWhRCAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAYBAAAA";
static const WCHAR kBadOddStrLen[] =
    L"1UWhRCAAAAAAAAAADAAAAAAAAAAAAAAABAAAAAabcBAAAA";
static const WCHAR kBadExtraGap[] =
    L"1UWhRCAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAxycBAAAA";
static const WCHAR kBadStrOverrun[] =
    L"1UWhRCAAAAAAAAAAIAAAAAAAAAAAAAAAAAAAAAabcBAAAA";
static const WCHAR kBadTrailerTooBig[] =
    L"1UWhRCAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAaBAAAA";
static const WCHAR kBadTrailerTooSmall[] =
    L"1UWhRCAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWBAAAA";
static const WCHAR kBadTrailerZero[] =
    L"1UWhRCAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
static const WCHAR kBadTrailerOdd[] =
    L"Z1UWhRCAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAZBAAAA";
static const WCHAR kBadTrailer12[] =
    L"1UWhRCAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAMAAAAA";
static const WCHAR kBadCount1008Header[] =
    L"1UWhRCAAAAA8DAAAAAAAAAAAAAAAAAAAAAAAAAYBAAAA";
static const WCHAR kBadCredTypeChar[] =
    L"1UWhRCAAAAQAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=AAAkBAAAA";

static int wopt_eq(const WCHAR *actual, const WCHAR *expected) {
    if (expected == NULL || expected[0] == L'\0') {
        return actual == NULL;
    }
    return actual != NULL && wcscmp(actual, expected) == 0;
}

static int ptr_in_alloc(const void *base, SIZE_T alloc_sz, const void *p, SIZE_T span) {
    uintptr_t b = (uintptr_t)base;
    uintptr_t x = (uintptr_t)p;
    return x >= b + sizeof(Z_CREDENTIAL_TARGET_INFORMATIONW) &&
           x <= b + alloc_sz &&
           span <= (b + alloc_sz) - x;
}

static int verify_target_info(
    const Z_CREDENTIAL_TARGET_INFORMATIONW *got,
    const Z_CREDENTIAL_TARGET_INFORMATIONW *want)
{
    if (!got) return 0;
    SIZE_T alloc_sz = LocalSize((HLOCAL)got);
    if (alloc_sz < sizeof(Z_CREDENTIAL_TARGET_INFORMATIONW)) return 0;

    if (got->Flags != want->Flags) return 0;
    if (got->CredTypeCount != want->CredTypeCount) return 0;
    if (want->CredTypeCount == 0u) {
        if (got->CredTypes != NULL) return 0;
    } else {
        if (!got->CredTypes) return 0;
        if (!ptr_in_alloc(got, alloc_sz, got->CredTypes, (SIZE_T)want->CredTypeCount * 4u))
            return 0;
        if (memcmp(got->CredTypes, want->CredTypes, (SIZE_T)want->CredTypeCount * 4u) != 0)
            return 0;
    }

    const WCHAR *got_s[7] = {
        got->TargetName, got->NetbiosServerName, got->DnsServerName,
        got->NetbiosDomainName, got->DnsDomainName, got->DnsTreeName, got->PackageName
    };
    const WCHAR *want_s[7] = {
        want->TargetName, want->NetbiosServerName, want->DnsServerName,
        want->NetbiosDomainName, want->DnsDomainName, want->DnsTreeName, want->PackageName
    };
    for (int i = 0; i < 7; i++) {
        if (!wopt_eq(got_s[i], want_s[i])) return 0;
        if (got_s[i] != NULL) {
            SIZE_T bytes = (wcslen(got_s[i]) + 1u) * sizeof(WCHAR);
            if (!ptr_in_alloc(got, alloc_sz, got_s[i], bytes)) return 0;
        }
    }
    return 1;
}

static int expect_unmarshal_fail(
    PFN_CredUnmarshalTargetInfo pUnmarshal,
    const WCHAR *wire,
    ULONG wire_bytes,
    int also_null_out,
    DWORD err_seed)
{
    Z_CREDENTIAL_TARGET_INFORMATIONW *sentinel_ti =
        (Z_CREDENTIAL_TARGET_INFORMATIONW *)(uintptr_t)0xCAFEBABE12345678ULL;
    Z_CREDENTIAL_TARGET_INFORMATIONW *ti = sentinel_ti;
    ULONG sz = 0xA5A55A5Au;

    SetLastError(err_seed);
    if (pUnmarshal(wire, wire_bytes, &ti, &sz) != Z_STATUS_INVALID_PARAMETER) return 0;
    if (ti != sentinel_ti || sz != 0xA5A55A5Au || GetLastError() != err_seed) return 0;

    if (also_null_out) {
        sz = 0x5A5AA5A5u;
        SetLastError(err_seed + 1u);
        if (pUnmarshal(wire, wire_bytes, NULL, &sz) != Z_STATUS_INVALID_PARAMETER) return 0;
        if (sz != 0x5A5AA5A5u || GetLastError() != err_seed + 1u) return 0;

        SetLastError(err_seed + 2u);
        if (pUnmarshal(wire, wire_bytes, NULL, NULL) != Z_STATUS_INVALID_PARAMETER) return 0;
        if (GetLastError() != err_seed + 2u) return 0;
    }
    return 1;
}

static void wr_ptr(void *dst, const void *val) {
    memcpy(dst, &val, sizeof(val));
}

static void *rd_ptr(const void *src) {
    void *v = NULL;
    memcpy(&v, src, sizeof(v));
    return v;
}

static void wr_u32(void *dst, ULONG val) {
    memcpy(dst, &val, sizeof(val));
}

static ULONG rd_u32(const void *src) {
    ULONG v = 0;
    memcpy(&v, src, sizeof(v));
    return v;
}

int main(void) {
    HMODULE sspi = LoadLibraryW(L"sspicli.dll");
    CHECK(sspi != NULL);

    PFN_CredMarshalTargetInfo pMarshal =
        (PFN_CredMarshalTargetInfo)(void *)GetProcAddress(sspi, "CredMarshalTargetInfo");
    PFN_CredUnmarshalTargetInfo pUnmarshal =
        (PFN_CredUnmarshalTargetInfo)(void *)GetProcAddress(sspi, "CredUnmarshalTargetInfo");
    CHECK(pMarshal != NULL && pUnmarshal != NULL);
    CHECK((void *)pMarshal != (void *)pUnmarshal);

    /* 1. Positive exact wire bytes against retail-derived literal fixtures + round-trip. */
    DWORD ct_rem1[1] = { 0xFEFEF7BEu };
    DWORD ct_rem2[2] = { 0x01020304u, 0xFFFE3FBEu };
    DWORD ct_rem0[3] = { 0x00000001u, 0x00000002u, 0x3FBE0005u };

    WCHAR s_empty[] = L"";
    WCHAR s_tgt1[] = L"tgt1", s_node1[] = L"node1", s_tree1[] = L"tree1", s_pkg1[] = L"pkg1";
    WCHAR s_ltgt[] = L"local_tgt", s_boxa[] = L"box_a", s_nodeb[] = L"node_b";
    WCHAR s_grpc[] = L"grp_c", s_nsd[] = L"ns_d", s_treee[] = L"tree_e";
    WCHAR s_pkgu[] = L"pkg_\x00E9\x03A9";
    WCHAR s_t3[] = L"t3", s_p3[] = L"p3";

    struct {
        Z_CREDENTIAL_TARGET_INFORMATIONW info;
        const WCHAR *expected;
        ULONG expected_bytes;
        DWORD seed;
    } pos_cases[] = {
        {
            { NULL, NULL, NULL, NULL, NULL, NULL, NULL, 0u, 0u, NULL },
            kFixMinimal, 88u, 0x55000001u
        },
        {
            { s_empty, s_empty, s_empty, s_empty, s_empty, s_empty, s_empty, 0u, 0u, NULL },
            kFixMinimal, 88u, 0x55000002u
        },
        {
            { s_tgt1, NULL, s_node1, s_empty, NULL, s_tree1, s_pkg1, 0x00000003u, 1u, ct_rem1 },
            kFixRem1, 136u, 0x55000003u
        },
        {
            { s_ltgt, s_boxa, s_nodeb, s_grpc, s_nsd, s_treee, s_pkgu, 0x80000007u, 2u, ct_rem2 },
            kFixRem2Full, 192u, 0x55000004u
        },
        {
            { s_t3, NULL, NULL, NULL, NULL, NULL, s_p3, 0x00000001u, 3u, ct_rem0 },
            kFixRem0, 128u, 0x55000005u
        },
    };

    for (size_t i = 0; i < sizeof(pos_cases) / sizeof(pos_cases[0]); i++) {
        CHECK(wcslen(pos_cases[i].expected) * sizeof(WCHAR) == pos_cases[i].expected_bytes);

        USHORT *wire = NULL;
        ULONG wire_bytes = 0xDEADBEEFu;
        SetLastError(pos_cases[i].seed);
        CHECK(pMarshal(&pos_cases[i].info, &wire, &wire_bytes) == Z_STATUS_SUCCESS);
        CHECK(GetLastError() == pos_cases[i].seed);
        CHECK(wire != NULL);
        CHECK(wire_bytes == pos_cases[i].expected_bytes);
        CHECK(LocalSize(wire) >= (SIZE_T)wire_bytes + sizeof(WCHAR));
        CHECK(wire[wire_bytes / sizeof(WCHAR)] == 0u);
        CHECK(memcmp(wire, pos_cases[i].expected, wire_bytes) == 0);

        Z_CREDENTIAL_TARGET_INFORMATIONW *out = NULL;
        ULONG out_bytes = 0xDEADBEEFu;
        SetLastError(pos_cases[i].seed + 0x10u);
        CHECK(pUnmarshal((const WCHAR *)wire, wire_bytes, &out, &out_bytes) == Z_STATUS_SUCCESS);
        CHECK(GetLastError() == pos_cases[i].seed + 0x10u);
        CHECK(out_bytes == wire_bytes);
        CHECK(verify_target_info(out, &pos_cases[i].info));
        CHECK(LocalFree(out) == NULL);
        CHECK(LocalFree(wire) == NULL);
    }

    /* 2. Suffix with arbitrary non-base64 / odd-WCHAR prefix & non-NUL end sentinel. */
    {
        const WCHAR *prefixes[] = { L"p:", L"abc", L"local!prefix@123:" };
        for (size_t p = 0; p < sizeof(prefixes) / sizeof(prefixes[0]); p++) {
            size_t plen = wcslen(prefixes[p]);
            size_t slen = wcslen(kFixRem2Full);
            WCHAR combined[256];
            CHECK(plen + slen + 2u <= 256u);
            memcpy(combined, prefixes[p], plen * sizeof(WCHAR));
            memcpy(combined + plen, kFixRem2Full, slen * sizeof(WCHAR));
            combined[plen + slen] = (WCHAR)0xCAFEu; /* not NUL-terminated at TargetNameLength */

            ULONG total_bytes = (ULONG)((plen + slen) * sizeof(WCHAR));
            Z_CREDENTIAL_TARGET_INFORMATIONW *out = NULL;
            ULONG suffix_bytes = 0u;
            SetLastError(0x55000020u + (DWORD)p);
            CHECK(pUnmarshal(combined, total_bytes, &out, &suffix_bytes) == Z_STATUS_SUCCESS);
            CHECK(GetLastError() == 0x55000020u + (DWORD)p);
            CHECK(suffix_bytes == 192u);
            CHECK(verify_target_info(out, &pos_cases[3].info));
            CHECK(LocalFree(out) == NULL);
        }
    }

    /* 3. Optional outputs on CredUnmarshalTargetInfo: (&ti, NULL), (NULL, &sz), (NULL, NULL). */
    {
        const WCHAR pfx[] = L"tag:";
        size_t plen = wcslen(pfx), slen = wcslen(kFixRem1);
        WCHAR buf[128];
        memcpy(buf, pfx, plen * sizeof(WCHAR));
        memcpy(buf + plen, kFixRem1, slen * sizeof(WCHAR));
        ULONG total_bytes = (ULONG)((plen + slen) * sizeof(WCHAR));

        Z_CREDENTIAL_TARGET_INFORMATIONW *out = NULL;
        SetLastError(0x55000030u);
        CHECK(pUnmarshal(buf, total_bytes, &out, NULL) == Z_STATUS_SUCCESS);
        CHECK(GetLastError() == 0x55000030u);
        CHECK(verify_target_info(out, &pos_cases[2].info));
        CHECK(LocalFree(out) == NULL);

        ULONG sz = 0xDEADBEEFu;
        SetLastError(0x55000031u);
        CHECK(pUnmarshal(buf, total_bytes, NULL, &sz) == Z_STATUS_SUCCESS);
        CHECK(GetLastError() == 0x55000031u);
        CHECK(sz == 136u);

        SetLastError(0x55000032u);
        CHECK(pUnmarshal(buf, total_bytes, NULL, NULL) == Z_STATUS_SUCCESS);
        CHECK(GetLastError() == 0x55000032u);
    }

    /* 4. Unaligned buffers with surrounding canary bytes (Marshal & Unmarshal). */
    {
        BYTE raw_ct[sizeof(ct_rem2) + 2];
        BYTE raw_s0[32], raw_s1[32], raw_s2[32], raw_s3[32], raw_s4[32], raw_s5[32], raw_s6[32];
        BYTE raw_info[sizeof(Z_CREDENTIAL_TARGET_INFORMATIONW) + 2];
        BYTE raw_out_ptr[sizeof(USHORT *) + 2];
        BYTE raw_out_sz[sizeof(ULONG) + 2];

        memset(raw_ct, 0x5A, sizeof(raw_ct));
        memset(raw_info, 0x5A, sizeof(raw_info));
        memset(raw_out_ptr, 0xA5, sizeof(raw_out_ptr));
        memset(raw_out_sz, 0xA5, sizeof(raw_out_sz));

        memcpy(raw_ct + 1, ct_rem2, sizeof(ct_rem2));
        memcpy(raw_s0 + 1, s_ltgt, sizeof(s_ltgt));
        memcpy(raw_s1 + 1, s_boxa, sizeof(s_boxa));
        memcpy(raw_s2 + 1, s_nodeb, sizeof(s_nodeb));
        memcpy(raw_s3 + 1, s_grpc, sizeof(s_grpc));
        memcpy(raw_s4 + 1, s_nsd, sizeof(s_nsd));
        memcpy(raw_s5 + 1, s_treee, sizeof(s_treee));
        memcpy(raw_s6 + 1, s_pkgu, sizeof(s_pkgu));

        Z_CREDENTIAL_TARGET_INFORMATIONW tmp_info = {
            (LPWSTR)(void *)(raw_s0 + 1), (LPWSTR)(void *)(raw_s1 + 1),
            (LPWSTR)(void *)(raw_s2 + 1), (LPWSTR)(void *)(raw_s3 + 1),
            (LPWSTR)(void *)(raw_s4 + 1), (LPWSTR)(void *)(raw_s5 + 1),
            (LPWSTR)(void *)(raw_s6 + 1), 0x80000007u, 2u, (LPDWORD)(void *)(raw_ct + 1)
        };
        memcpy(raw_info + 1, &tmp_info, sizeof(tmp_info));

        SetLastError(0x55000040u);
        CHECK(pMarshal(
            (const Z_CREDENTIAL_TARGET_INFORMATIONW *)(const void *)(raw_info + 1),
            (USHORT **)(void *)(raw_out_ptr + 1),
            (ULONG *)(void *)(raw_out_sz + 1)) == Z_STATUS_SUCCESS);
        CHECK(GetLastError() == 0x55000040u);
        CHECK(raw_out_ptr[0] == 0xA5 && raw_out_ptr[sizeof(USHORT *) + 1] == 0xA5);
        CHECK(raw_out_sz[0] == 0xA5 && raw_out_sz[sizeof(ULONG) + 1] == 0xA5);

        USHORT *wire = (USHORT *)rd_ptr(raw_out_ptr + 1);
        ULONG wire_bytes = rd_u32(raw_out_sz + 1);
        CHECK(wire != NULL && wire_bytes == 192u);
        CHECK(wire[wire_bytes / sizeof(WCHAR)] == 0u);
        CHECK(memcmp(wire, kFixRem2Full, wire_bytes) == 0);

        /* Unaligned wire input (with prefix) + unaligned output slots for Unmarshal. */
        BYTE raw_wire[256];
        BYTE raw_ti_out[sizeof(void *) + 2];
        BYTE raw_ti_sz[sizeof(ULONG) + 2];
        memset(raw_wire, 0x77, sizeof(raw_wire));
        memset(raw_ti_out, 0xC3, sizeof(raw_ti_out));
        memset(raw_ti_sz, 0xC3, sizeof(raw_ti_sz));

        const WCHAR pfx[] = L"unaligned!";
        size_t plen_b = wcslen(pfx) * sizeof(WCHAR);
        memcpy(raw_wire + 1, pfx, plen_b);
        memcpy(raw_wire + 1 + plen_b, wire, wire_bytes);

        SetLastError(0x55000041u);
        CHECK(pUnmarshal(
            (const WCHAR *)(const void *)(raw_wire + 1),
            (ULONG)(plen_b + wire_bytes),
            (Z_CREDENTIAL_TARGET_INFORMATIONW **)(void *)(raw_ti_out + 1),
            (ULONG *)(void *)(raw_ti_sz + 1)) == Z_STATUS_SUCCESS);
        CHECK(GetLastError() == 0x55000041u);
        CHECK(raw_ti_out[0] == 0xC3 && raw_ti_out[sizeof(void *) + 1] == 0xC3);
        CHECK(raw_ti_sz[0] == 0xC3 && raw_ti_sz[sizeof(ULONG) + 1] == 0xC3);

        Z_CREDENTIAL_TARGET_INFORMATIONW *out =
            (Z_CREDENTIAL_TARGET_INFORMATIONW *)rd_ptr(raw_ti_out + 1);
        CHECK(rd_u32(raw_ti_sz + 1) == 192u);
        CHECK(verify_target_info(out, &pos_cases[3].info));

        /* Unaligned failure must leave sentinels and canaries intact. */
        void *sent = (void *)(uintptr_t)0x1122334455667788ULL;
        wr_ptr(raw_ti_out + 1, sent);
        wr_u32(raw_ti_sz + 1, 0x99887766u);
        SetLastError(0x55000042u);
        CHECK(pUnmarshal(
            (const WCHAR *)(const void *)(raw_wire + 1),
            (ULONG)(plen_b + wire_bytes - 2u),
            (Z_CREDENTIAL_TARGET_INFORMATIONW **)(void *)(raw_ti_out + 1),
            (ULONG *)(void *)(raw_ti_sz + 1)) == Z_STATUS_INVALID_PARAMETER);
        CHECK(GetLastError() == 0x55000042u);
        CHECK(rd_ptr(raw_ti_out + 1) == sent && rd_u32(raw_ti_sz + 1) == 0x99887766u);
        CHECK(raw_ti_out[0] == 0xC3 && raw_ti_out[sizeof(void *) + 1] == 0xC3);
        CHECK(raw_ti_sz[0] == 0xC3 && raw_ti_sz[sizeof(ULONG) + 1] == 0xC3);

        CHECK(LocalFree(out) == NULL);
        CHECK(LocalFree(wire) == NULL);
    }

    /* 5. Boundary counts (0x3ef accepted vs 0x3f0 rejected) and alloc cap (0x1a4e vs 0x1a50). */
    {
        static DWORD types_1008[Z_MAX_CRED_TYPES + 1u];
        for (ULONG i = 0; i <= Z_MAX_CRED_TYPES; i++) {
            types_1008[i] = 0x10000000u + i;
        }
        static WCHAR big_str[3326];
        for (size_t i = 0; i < 3325u; i++) {
            big_str[i] = (WCHAR)(L'a' + (i % 26u));
        }

        /* 5a. Max CredTypeCount = 0x3ef (1007): encoded = 10742 bytes -> total 10830 bytes. */
        Z_CREDENTIAL_TARGET_INFORMATIONW ti_1007 = {
            NULL, NULL, NULL, NULL, NULL, NULL, NULL, 0u, Z_MAX_CRED_TYPES, types_1008
        };
        USHORT *wire = NULL;
        ULONG wire_bytes = 0u;
        SetLastError(0x55000050u);
        CHECK(pMarshal(&ti_1007, &wire, &wire_bytes) == Z_STATUS_SUCCESS);
        CHECK(GetLastError() == 0x55000050u);
        CHECK(wire_bytes == 10830u && wire[wire_bytes / 2u] == 0u);

        Z_CREDENTIAL_TARGET_INFORMATIONW *out = NULL;
        ULONG out_bytes = 0u;
        SetLastError(0x55000051u);
        CHECK(pUnmarshal((const WCHAR *)wire, wire_bytes, &out, &out_bytes) == Z_STATUS_SUCCESS);
        CHECK(GetLastError() == 0x55000051u && out_bytes == 10830u);
        CHECK(verify_target_info(out, &ti_1007));
        CHECK(LocalFree(out) == NULL && LocalFree(wire) == NULL);

        /* 5b. CredTypeCount = 0x3f0 (1008): Marshal succeeds (10840 bytes), Unmarshal rejects. */
        Z_CREDENTIAL_TARGET_INFORMATIONW ti_1008 = {
            NULL, NULL, NULL, NULL, NULL, NULL, NULL, 0u, Z_MAX_CRED_TYPES + 1u, types_1008
        };
        wire = NULL;
        wire_bytes = 0u;
        SetLastError(0x55000052u);
        CHECK(pMarshal(&ti_1008, &wire, &wire_bytes) == Z_STATUS_SUCCESS);
        CHECK(GetLastError() == 0x55000052u);
        CHECK(wire_bytes == 10840u && wire[wire_bytes / 2u] == 0u);
        CHECK(expect_unmarshal_fail(pUnmarshal, (const WCHAR *)wire, wire_bytes, 1, 0x55000053u));
        CHECK(LocalFree(wire) == NULL);

        /* 5c. Exact alloc cap 0x1a4e: 0 types + 3324 WCHARs (6648 + 0x56 = 0x1a4e) succeeds. */
        big_str[3324] = L'\0';
        Z_CREDENTIAL_TARGET_INFORMATIONW ti_cap = {
            big_str, NULL, NULL, NULL, NULL, NULL, NULL, 0u, 0u, NULL
        };
        wire = NULL;
        wire_bytes = 0u;
        CHECK(pMarshal(&ti_cap, &wire, &wire_bytes) == Z_STATUS_SUCCESS);
        CHECK(wire_bytes == 6736u && wire[wire_bytes / 2u] == 0u);
        out = NULL;
        out_bytes = 0u;
        CHECK(pUnmarshal((const WCHAR *)wire, wire_bytes, &out, &out_bytes) == Z_STATUS_SUCCESS);
        CHECK(out_bytes == 6736u && verify_target_info(out, &ti_cap));
        CHECK(LocalFree(out) == NULL && LocalFree(wire) == NULL);

        /* 5d. Over alloc cap 0x1a50: 0 types + 3325 WCHARs (6650 + 0x56 = 0x1a50) rejected. */
        big_str[3324] = L'z';
        big_str[3325] = L'\0';
        wire = NULL;
        wire_bytes = 0u;
        CHECK(pMarshal(&ti_cap, &wire, &wire_bytes) == Z_STATUS_SUCCESS);
        CHECK(wire_bytes == 6738u && wire[wire_bytes / 2u] == 0u);
        CHECK(expect_unmarshal_fail(pUnmarshal, (const WCHAR *)wire, wire_bytes, 0, 0x55000056u));
        CHECK(LocalFree(wire) == NULL);

        /* 5e. Combined cap: 1007 types (4028) + 1310 WCHARs (2620) + 0x56 = 0x1a4e succeeds;
               1007 types + 1311 WCHARs (2622) + 0x56 = 0x1a50 fails. */
        big_str[1310] = L'\0';
        Z_CREDENTIAL_TARGET_INFORMATIONW ti_combo = {
            big_str, NULL, NULL, NULL, NULL, NULL, NULL, 0u, Z_MAX_CRED_TYPES, types_1008
        };
        wire = NULL;
        wire_bytes = 0u;
        CHECK(pMarshal(&ti_combo, &wire, &wire_bytes) == Z_STATUS_SUCCESS);
        CHECK(wire_bytes == 13450u);
        out = NULL;
        out_bytes = 0u;
        CHECK(pUnmarshal((const WCHAR *)wire, wire_bytes, &out, &out_bytes) == Z_STATUS_SUCCESS);
        CHECK(out_bytes == 13450u && verify_target_info(out, &ti_combo));
        CHECK(LocalFree(out) == NULL && LocalFree(wire) == NULL);

        big_str[1310] = L'q';
        big_str[1311] = L'\0';
        wire = NULL;
        wire_bytes = 0u;
        CHECK(pMarshal(&ti_combo, &wire, &wire_bytes) == Z_STATUS_SUCCESS);
        CHECK(wire_bytes == 13452u);
        CHECK(expect_unmarshal_fail(pUnmarshal, (const WCHAR *)wire, wire_bytes, 0, 0x55000059u));
        CHECK(LocalFree(wire) == NULL);
    }

    /* 6. Invalid wire / length / alphabet / header / trailer cases. */
    {
        /* Length <= 12 or odd (including NULL pointer when rejected before deref). */
        CHECK(expect_unmarshal_fail(pUnmarshal, NULL, 0u, 1, 0x55000060u));
        CHECK(expect_unmarshal_fail(pUnmarshal, NULL, 12u, 1, 0x55000063u));
        CHECK(expect_unmarshal_fail(pUnmarshal, NULL, 13u, 1, 0x55000066u));
        CHECK(expect_unmarshal_fail(pUnmarshal, kFixMinimal, 0u, 1, 0x55000069u));
        CHECK(expect_unmarshal_fail(pUnmarshal, kFixMinimal, 2u, 1, 0x5500006Cu));
        CHECK(expect_unmarshal_fail(pUnmarshal, kFixMinimal, 12u, 1, 0x5500006Fu));
        CHECK(expect_unmarshal_fail(pUnmarshal, kFixMinimal, 13u, 1, 0x55000072u));
        CHECK(expect_unmarshal_fail(pUnmarshal, kFixMinimal, 87u, 1, 0x55000075u));
        CHECK(expect_unmarshal_fail(pUnmarshal, kFixMinimal, 89u, 1, 0x55000078u));
        /* Including trailing NUL in TargetNameLength fails trailer decode. */
        CHECK(expect_unmarshal_fail(pUnmarshal, kFixMinimal, 90u, 1, 0x5500007Bu));

        /* Invalid CredBase64 characters (RFC/URL base64 '=', '+', '/', '_', NUL, high-byte). */
        const WCHAR bad_chars[] = { L'=', L'+', L'/', L'_', L'\0', (WCHAR)0x0141u };
        for (size_t c = 0; c < sizeof(bad_chars) / sizeof(bad_chars[0]); c++) {
            WCHAR mut[45];
            memcpy(mut, kFixMinimal, sizeof(kFixMinimal));
            mut[6] = bad_chars[c]; /* corrupt header */
            CHECK(expect_unmarshal_fail(pUnmarshal, mut, 88u, 1, 0x55000080u + (DWORD)(c * 8u)));

            memcpy(mut, kFixMinimal, sizeof(kFixMinimal));
            mut[40] = bad_chars[c]; /* corrupt trailer */
            CHECK(expect_unmarshal_fail(pUnmarshal, mut, 88u, 1, 0x55000084u + (DWORD)(c * 8u)));
        }

        /* Structural malformed literal fixtures (rejected with both TargetInfo != NULL and NULL). */
        struct {
            const WCHAR *wire;
            ULONG bytes;
            int also_null;
            DWORD seed;
        } bad_wires[] = {
            { kBadMagic,           88u,  1, 0x550000C0u },
            { kBadOddStrLen,       92u,  1, 0x550000C4u },
            { kBadExtraGap,        92u,  1, 0x550000C8u },
            { kBadStrOverrun,      92u,  1, 0x550000CCu },
            { kBadTrailerTooBig,   88u,  1, 0x550000D0u },
            { kBadTrailerTooSmall, 88u,  1, 0x550000D4u },
            { kBadTrailerZero,     88u,  1, 0x550000D8u },
            { kBadTrailerOdd,      90u,  1, 0x550000DCu },
            { kBadTrailer12,       88u,  1, 0x550000E0u },
            { kBadCount1008Header, 88u,  1, 0x550000E4u },
            { kBadCredTypeChar,    100u, 0, 0x550000E8u },
        };
        for (size_t i = 0; i < sizeof(bad_wires) / sizeof(bad_wires[0]); i++) {
            CHECK(expect_unmarshal_fail(
                pUnmarshal, bad_wires[i].wire, bad_wires[i].bytes,
                bad_wires[i].also_null, bad_wires[i].seed));
        }
    }

    /* 7. Guard pages at 0x4000 stride: exact-end reads/writes against PAGE_NOACCESS & PAGE_READONLY. */
    {
        BYTE *pages = (BYTE *)VirtualAlloc(
            NULL, 3u * Z_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(pages != NULL);
        BYTE *page0 = pages;
        BYTE *page1 = pages + Z_PAGE_STRIDE;
        BYTE *page2 = pages + 2u * Z_PAGE_STRIDE;

        /* Prepare read-only page2 fixtures before locking to PAGE_READONLY. */
        WCHAR *ro_str = (WCHAR *)(void *)(page2 + 0x100u);
        memcpy(ro_str, s_ltgt, sizeof(s_ltgt));
        DWORD *ro_ct = (DWORD *)(void *)(page2 + 0x200u);
        memcpy(ro_ct, ct_rem1, sizeof(ct_rem1));
        Z_CREDENTIAL_TARGET_INFORMATIONW *ro_info =
            (Z_CREDENTIAL_TARGET_INFORMATIONW *)(void *)(page2 + 0x300u);
        memset(ro_info, 0, sizeof(*ro_info));
        ro_info->TargetName = ro_str;
        ro_info->Flags = 0x00000003u;
        ro_info->CredTypeCount = 1u;
        ro_info->CredTypes = ro_ct;
        WCHAR *ro_wire = (WCHAR *)(void *)(page2 + 0x400u);
        memcpy(ro_wire, kFixRem2Full, 192u);

        DWORD old_prot = 0u;
        CHECK(VirtualProtect(page1, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);
        CHECK(VirtualProtect(page2, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot) != FALSE);

        /* 7a. CredMarshalTargetInfo: struct flush at page1 - 0x48, CredTypes flush at page1 - 4
               (rem 1) and page1 - 8 (rem 2), string flush at page1 - sizeof(s_tgt1). */
        {
            DWORD *edge_ct1 = (DWORD *)(void *)(page1 - sizeof(ct_rem1));
            memcpy(edge_ct1, ct_rem1, sizeof(ct_rem1));
            Z_CREDENTIAL_TARGET_INFORMATIONW ti_e1 = {
                s_tgt1, NULL, s_node1, NULL, NULL, s_tree1, s_pkg1, 0x00000003u, 1u, edge_ct1
            };
            USHORT *wire = NULL;
            ULONG sz = 0u;
            SetLastError(0x55000100u);
            CHECK(pMarshal(&ti_e1, &wire, &sz) == Z_STATUS_SUCCESS);
            CHECK(GetLastError() == 0x55000100u && sz == 136u);
            CHECK(memcmp(wire, kFixRem1, 136u) == 0 && wire[68] == 0u);
            CHECK(LocalFree(wire) == NULL);

            DWORD *edge_ct2 = (DWORD *)(void *)(page1 - sizeof(ct_rem2));
            memcpy(edge_ct2, ct_rem2, sizeof(ct_rem2));
            Z_CREDENTIAL_TARGET_INFORMATIONW ti_e2 = {
                s_ltgt, s_boxa, s_nodeb, s_grpc, s_nsd, s_treee, s_pkgu, 0x80000007u, 2u, edge_ct2
            };
            wire = NULL;
            sz = 0u;
            CHECK(pMarshal(&ti_e2, &wire, &sz) == Z_STATUS_SUCCESS);
            CHECK(sz == 192u && memcmp(wire, kFixRem2Full, 192u) == 0);
            CHECK(LocalFree(wire) == NULL);

            WCHAR *edge_str = (WCHAR *)(void *)(page1 - sizeof(s_tgt1));
            memcpy(edge_str, s_tgt1, sizeof(s_tgt1));
            Z_CREDENTIAL_TARGET_INFORMATIONW *edge_info =
                (Z_CREDENTIAL_TARGET_INFORMATIONW *)(void *)(page1 - sizeof(*edge_info));
            /* Keep edge_str and edge_info disjoint on page0 when testing each flush. */
            Z_CREDENTIAL_TARGET_INFORMATIONW ti_str = {
                edge_str, NULL, s_node1, NULL, NULL, s_tree1, s_pkg1, 0x00000003u, 1u, ct_rem1
            };
            wire = NULL;
            sz = 0u;
            CHECK(pMarshal(&ti_str, &wire, &sz) == Z_STATUS_SUCCESS);
            CHECK(sz == 136u && memcmp(wire, kFixRem1, 136u) == 0);
            CHECK(LocalFree(wire) == NULL);

            *edge_info = pos_cases[3].info;
            wire = NULL;
            sz = 0u;
            CHECK(pMarshal(edge_info, &wire, &sz) == Z_STATUS_SUCCESS);
            CHECK(sz == 192u && memcmp(wire, kFixRem2Full, 192u) == 0);
            CHECK(LocalFree(wire) == NULL);

            /* Inputs on PAGE_READONLY + exact-end output slots flush against PAGE_NOACCESS. */
            page1[-(int)sizeof(USHORT *) - 1] = 0x6Cu;
            USHORT **edge_buf_out = (USHORT **)(void *)(page1 - sizeof(USHORT *));
            ULONG *edge_sz_out = (ULONG *)(void *)(page0 + 0x100u);
            SetLastError(0x55000101u);
            CHECK(pMarshal(ro_info, edge_buf_out, edge_sz_out) == Z_STATUS_SUCCESS);
            CHECK(GetLastError() == 0x55000101u && page1[-(int)sizeof(USHORT *) - 1] == 0x6Cu);
            wire = *edge_buf_out;
            CHECK(wire != NULL && *edge_sz_out == 118u && wire[59] == 0u);
            CHECK(LocalFree(wire) == NULL);

            page1[-5] = 0x5Du;
            USHORT *buf_out = NULL;
            CHECK(pMarshal(ro_info, &buf_out, (ULONG *)(void *)(page1 - 4u)) == Z_STATUS_SUCCESS);
            CHECK(page1[-5] == 0x5Du && rd_u32(page1 - 4u) == 118u && buf_out != NULL);
            CHECK(LocalFree(buf_out) == NULL);
        }

        /* 7b. CredUnmarshalTargetInfo: wire blob (no trailing NUL!) flush at page1 - len,
               prefix + wire flush at page1 - total, PAGE_READONLY wire, exact-end outputs. */
        {
            BYTE *edge_wire = page1 - 192u;
            memcpy(edge_wire, kFixRem2Full, 192u);
            Z_CREDENTIAL_TARGET_INFORMATIONW *out = NULL;
            ULONG out_sz = 0u;
            SetLastError(0x55000102u);
            CHECK(pUnmarshal((const WCHAR *)(const void *)edge_wire, 192u, &out, &out_sz)
                  == Z_STATUS_SUCCESS);
            CHECK(GetLastError() == 0x55000102u && out_sz == 192u);
            CHECK(verify_target_info(out, &pos_cases[3].info));
            CHECK(LocalFree(out) == NULL);

            const WCHAR pfx[] = L"guard_pfx:";
            size_t pbytes = wcslen(pfx) * sizeof(WCHAR);
            BYTE *edge_pfx_wire = page1 - (pbytes + 136u);
            memcpy(edge_pfx_wire, pfx, pbytes);
            memcpy(edge_pfx_wire + pbytes, kFixRem1, 136u);
            out = NULL;
            out_sz = 0u;
            CHECK(pUnmarshal(
                (const WCHAR *)(const void *)edge_pfx_wire,
                (ULONG)(pbytes + 136u), &out, &out_sz) == Z_STATUS_SUCCESS);
            CHECK(out_sz == 136u && verify_target_info(out, &pos_cases[2].info));
            CHECK(LocalFree(out) == NULL);

            /* PAGE_READONLY wire + exact-end *TargetInfo and *TargetInfoSize outputs. */
            page1[-(int)sizeof(void *) - 1] = 0x3Eu;
            Z_CREDENTIAL_TARGET_INFORMATIONW **edge_ti_out =
                (Z_CREDENTIAL_TARGET_INFORMATIONW **)(void *)(page1 - sizeof(void *));
            SetLastError(0x55000103u);
            CHECK(pUnmarshal(ro_wire, 192u, edge_ti_out, NULL) == Z_STATUS_SUCCESS);
            CHECK(GetLastError() == 0x55000103u && page1[-(int)sizeof(void *) - 1] == 0x3Eu);
            CHECK(verify_target_info(*edge_ti_out, &pos_cases[3].info));
            CHECK(LocalFree(*edge_ti_out) == NULL);

            page1[-5] = 0x4Fu;
            SetLastError(0x55000104u);
            CHECK(pUnmarshal(ro_wire, 192u, NULL, (ULONG *)(void *)(page1 - 4u))
                  == Z_STATUS_SUCCESS);
            CHECK(GetLastError() == 0x55000104u && page1[-5] == 0x4Fu);
            CHECK(rd_u32(page1 - 4u) == 192u);
        }

        CHECK(VirtualFree(pages, 0u, MEM_RELEASE) != FALSE);
    }

    CHECK(FreeLibrary(sspi) != FALSE);
    puts("PASS zero_target550");
    return 0;
}
