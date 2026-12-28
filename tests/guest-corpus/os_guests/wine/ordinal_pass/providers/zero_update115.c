// Dynamic Win64 guest test for Windows 2000 dnsapi.dll dynamic-update exports:
// DnsAddRecordSet_A, DnsAddRecordSet_UTF8, DnsAddRecordSet_W,
// DnsModifyRecordSet_A, DnsModifyRecordSet_UTF8, DnsModifyRecordSet_W,
// and DnsUpdate.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

typedef LONG (WINAPI *DnsAddRecordSetFn)(HANDLE, void *, DWORD, void *);
typedef LONG (WINAPI *DnsModifyRecordSetFn)(HANDLE, void *, void *, DWORD, void *);
typedef LONG (WINAPI *DnsUpdateFn)(void *, DWORD, void *, HANDLE, void **);

typedef LONG (WINAPI *DnsAcquireContextHandleWFn)(DWORD, void *, HANDLE *);
typedef void (WINAPI *DnsReleaseContextHandleFn)(HANDLE);
typedef LONG (WINAPI *DnsQueryAFn)(LPCSTR, WORD, DWORD, void *, void **, void **);
typedef LONG (WINAPI *DnsQueryWFn)(LPCWSTR, WORD, DWORD, void *, void **, void **);
typedef LONG (WINAPI *DnsUpdateTestWFn)(HANDLE, LPCWSTR, DWORD, void *);
typedef LONG (WINAPI *DnsRemoveRegistrationsFn)(void);
typedef void (WINAPI *DnsRecordListFreeFn)(void *, DWORD);

#define DNS_TYPE_A_VAL              0x0001u
#define DNS_TYPE_CNAME_VAL          0x0005u
#define DNS_TYPE_ANY_VAL            0x00FFu

#define DNS_QUERY_NO_WIRE_VAL       0x00000010u
#define DNS_FREE_RECORD_LIST_VAL    1u

#define DNS_CHARSET_UNKNOWN_VAL     0u
#define DNS_CHARSET_UNICODE_VAL     1u
#define DNS_CHARSET_UTF8_VAL        2u
#define DNS_CHARSET_ANSI_VAL        3u

#define DNSREC_PREREQ_VAL           1u
#define DNSREC_UPDATE_VAL           2u
#define DNSREC_DELETE_VAL           4u

#define DNS_UPDATE_SHARED_VAL       0x00000001u
#define DNS_UPDATE_RESERVED_VAL     0xFFFF0000u

#define DNS_ERR_NAME_ERROR_VAL      9003L
#define DNS_ERR_YXDOMAIN_VAL        9006L
#define DNS_ERR_YXRRSET_VAL         9007L
#define DNS_ERR_NXRRSET_VAL         9008L
#define DNS_ERR_TRY_AGAIN_VAL       9554L
#define DNS_ERR_NOT_UNIQUE_VAL      9555L

typedef struct {
    void       *pNext;
    const void *pName;
    WORD        wType;
    WORD        wDataLength;
    DWORD       Flags;
    DWORD       dwTtl;
    DWORD       dwReserved;
} local_dns_hdr_64;

typedef struct {
    void       *pNext;
    const void *pName;
    WORD        wType;
    WORD        wDataLength;
    DWORD       Flags;
    DWORD       dwTtl;
    DWORD       dwReserved;
    DWORD       IpAddress;
    DWORD       _pad;
} local_dns_a_64;

typedef struct {
    void       *pNext;
    const void *pName;
    WORD        wType;
    WORD        wDataLength;
    DWORD       Flags;
    DWORD       dwTtl;
    DWORD       dwReserved;
    const void *pNameHost;
} local_dns_cname_64;

_Static_assert(sizeof(local_dns_hdr_64) == 32, "DNS_RECORD header size");
_Static_assert(offsetof(local_dns_a_64, IpAddress) == 32, "DNS_A_DATA offset");
_Static_assert(offsetof(local_dns_cname_64, pNameHost) == 32, "DNS_PTR_DATA offset");

#define GET_DNS(type, var, sym)                                 \
    type var = (type)(void *)GetProcAddress(dns, #sym);         \
    CHECK(var != NULL)

static DWORD make_flags(DWORD section, DWORD del, DWORD charset) {
    return (section & 0x3u) | ((del & 0x1u) << 2) | ((charset & 0x3u) << 3);
}

static DWORD make_ip4(BYTE a, BYTE b, BYTE c, BYTE d) {
    BYTE raw[4] = { a, b, c, d };
    DWORD out = 0;
    memcpy(&out, raw, 4);
    return out;
}

static int query_a_count_and_check(
    DnsQueryAFn pQueryA,
    DnsRecordListFreeFn pFreeList,
    const char *name,
    DWORD expected_ip,
    int *found_expected
) {
    void *list = NULL;
    if (found_expected) {
        *found_expected = 0;
    }
    LONG st = pQueryA(name, DNS_TYPE_A_VAL, DNS_QUERY_NO_WIRE_VAL, NULL, &list, NULL);
    if (st != ERROR_SUCCESS || list == NULL) {
        return 0;
    }
    int count = 0;
    const local_dns_a_64 *cur = (const local_dns_a_64 *)list;
    while (cur != NULL) {
        if (cur->wType == DNS_TYPE_A_VAL) {
            count++;
            if (found_expected && cur->IpAddress == expected_ip) {
                *found_expected = 1;
            }
        }
        cur = (const local_dns_a_64 *)cur->pNext;
    }
    pFreeList(list, DNS_FREE_RECORD_LIST_VAL);
    return count;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dns = LoadLibraryW(L"dnsapi.dll");
    CHECK(k32 != NULL && dns != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(dns));

    GET_DNS(DnsAddRecordSetFn, pAddA, DnsAddRecordSet_A);
    GET_DNS(DnsAddRecordSetFn, pAddUtf8, DnsAddRecordSet_UTF8);
    GET_DNS(DnsAddRecordSetFn, pAddW, DnsAddRecordSet_W);
    GET_DNS(DnsModifyRecordSetFn, pModA, DnsModifyRecordSet_A);
    GET_DNS(DnsModifyRecordSetFn, pModUtf8, DnsModifyRecordSet_UTF8);
    GET_DNS(DnsModifyRecordSetFn, pModW, DnsModifyRecordSet_W);
    GET_DNS(DnsUpdateFn, pDnsUpdate, DnsUpdate);

    GET_DNS(DnsAcquireContextHandleWFn, pAcqCtx, DnsAcquireContextHandle_W);
    GET_DNS(DnsReleaseContextHandleFn, pRelCtx, DnsReleaseContextHandle);
    GET_DNS(DnsQueryAFn, pQueryA, DnsQuery_A);
    GET_DNS(DnsQueryWFn, pQueryW, DnsQuery_W);
    GET_DNS(DnsUpdateTestWFn, pUpdateTestW, DnsUpdateTest_W);
    GET_DNS(DnsRemoveRegistrationsFn, pRemoveRegs, DnsRemoveRegistrations);
    GET_DNS(DnsRecordListFreeFn, pFreeList, DnsRecordListFree);

    CHECK(pAddA(NULL, NULL, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pRemoveRegs() == ERROR_SUCCESS);

    HANDLE ctx = NULL;
    CHECK(pAcqCtx(0u, NULL, &ctx) == ERROR_SUCCESS && ctx != NULL);

    /* Odd-aligned valid IP4_ARRAY server list with guard bytes. */
    BYTE odd_servers[10];
    memset(odd_servers, 0x5A, sizeof(odd_servers));
    DWORD srv_count = 1u;
    DWORD srv_ip = make_ip4(127, 0, 0, 1);
    memcpy(odd_servers + 1, &srv_count, 4);
    memcpy(odd_servers + 5, &srv_ip, 4);

    /* -------------------------------------------------------------------
     * 1. DnsAddRecordSet_{A,UTF8,W} (4-arg Win2000 ABI: hCredentials first)
     * ------------------------------------------------------------------- */
    {
        WCHAR host_w_mut[] = L"ADD115.GUEST.TEST.";

        local_dns_a_64 rec_w1;
        memset(&rec_w1, 0, sizeof(rec_w1));
        rec_w1.pName = host_w_mut;
        rec_w1.wType = DNS_TYPE_A_VAL;
        rec_w1.wDataLength = 4u;
        rec_w1.Flags = make_flags(0u, 0u, DNS_CHARSET_UNKNOWN_VAL);
        rec_w1.dwTtl = 120u;
        rec_w1.IpAddress = make_ip4(192, 0, 2, 11);

        BYTE odd_rec[sizeof(local_dns_a_64) + 2];
        memset(odd_rec, 0x33, sizeof(odd_rec));
        memcpy(odd_rec + 1, &rec_w1, sizeof(rec_w1));

        CHECK(pAddW(ctx, odd_rec + 1, 0u, odd_servers + 1) == ERROR_SUCCESS);
        CHECK(odd_rec[0] == 0x33u && odd_rec[sizeof(odd_rec) - 1] == 0x33u);
        CHECK(odd_servers[0] == 0x5Au && odd_servers[9] == 0x5Au);

        /* Mutate caller memory to verify private ownership in the store. */
        host_w_mut[0] = L'Z';
        rec_w1.IpAddress = make_ip4(10, 0, 0, 99);
        memcpy(odd_rec + 1, &rec_w1, sizeof(rec_w1));

        int has_ip1 = 0;
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "add115.guest.test", make_ip4(192, 0, 2, 11), &has_ip1) == 1);
        CHECK(has_ip1 == 1);
        CHECK(pUpdateTestW(ctx, L"add115.guest.test", 0u, NULL) == DNS_ERR_YXDOMAIN_VAL);

        /* Idempotent unique re-add via DnsAddRecordSet_A succeeds. */
        local_dns_a_64 rec_a1;
        memset(&rec_a1, 0, sizeof(rec_a1));
        rec_a1.pName = "add115.guest.test";
        rec_a1.wType = DNS_TYPE_A_VAL;
        rec_a1.wDataLength = 4u;
        rec_a1.Flags = make_flags(0u, 0u, DNS_CHARSET_ANSI_VAL);
        rec_a1.dwTtl = 60u;
        rec_a1.IpAddress = make_ip4(192, 0, 2, 11);
        CHECK(pAddA(ctx, &rec_a1, 0u, NULL) == ERROR_SUCCESS);

        /* Conflicting unique add via DnsAddRecordSet_UTF8 fails with NOT_UNIQUE. */
        local_dns_a_64 rec_u8_2;
        memset(&rec_u8_2, 0, sizeof(rec_u8_2));
        rec_u8_2.pName = "ADD115.GUEST.TEST";
        rec_u8_2.wType = DNS_TYPE_A_VAL;
        rec_u8_2.wDataLength = 4u;
        rec_u8_2.Flags = make_flags(0u, 0u, DNS_CHARSET_UTF8_VAL);
        rec_u8_2.dwTtl = 60u;
        rec_u8_2.IpAddress = make_ip4(192, 0, 2, 22);
        CHECK(pAddUtf8(ctx, &rec_u8_2, 0u, NULL) == DNS_ERR_NOT_UNIQUE_VAL);
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "add115.guest.test", make_ip4(192, 0, 2, 11), &has_ip1) == 1);

        /* Shared add merges the second IP. */
        CHECK(pAddUtf8(ctx, &rec_u8_2, DNS_UPDATE_SHARED_VAL, NULL) == ERROR_SUCCESS);
        int has_ip2 = 0;
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "add115.guest.test", make_ip4(192, 0, 2, 22), &has_ip2) == 2);
        CHECK(has_ip2 == 1);

        /* CNAME exclusivity checks. */
        local_dns_cname_64 cname_conflict;
        memset(&cname_conflict, 0, sizeof(cname_conflict));
        cname_conflict.pName = "add115.guest.test";
        cname_conflict.wType = DNS_TYPE_CNAME_VAL;
        cname_conflict.wDataLength = 8u;
        cname_conflict.Flags = make_flags(0u, 0u, DNS_CHARSET_ANSI_VAL);
        cname_conflict.dwTtl = 60u;
        cname_conflict.pNameHost = "canon.guest.test";
        CHECK(pAddA(ctx, &cname_conflict, 0u, NULL) == DNS_ERR_YXDOMAIN_VAL);

        local_dns_cname_64 cname_ok = cname_conflict;
        cname_ok.pName = "alias115.guest.test";
        CHECK(pAddA(ctx, &cname_ok, 0u, NULL) == ERROR_SUCCESS);
        CHECK(pAddA(ctx, &cname_ok, 0u, NULL) == ERROR_SUCCESS);

        local_dns_a_64 a_on_cname = rec_a1;
        a_on_cname.pName = "alias115.guest.test";
        CHECK(pAddA(ctx, &a_on_cname, 0u, NULL) == DNS_ERR_TRY_AGAIN_VAL);
        CHECK(pAddA(ctx, &a_on_cname, DNS_UPDATE_SHARED_VAL, NULL) == DNS_ERR_YXRRSET_VAL);

        /* Negative guards. */
        CHECK(pAddA(ctx, NULL, 0u, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pAddUtf8(ctx, (void *)(uintptr_t)0x1000u, 0u, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pAddW(ctx, (void *)(uintptr_t)0x1000u, 0u, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pAddA(ctx, &rec_a1, DNS_UPDATE_RESERVED_VAL, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pAddA(ctx, &rec_a1, 0u, (void *)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);

        local_dns_a_64 bad_rec = rec_a1;
        bad_rec.wType = DNS_TYPE_ANY_VAL;
        CHECK(pAddA(ctx, &bad_rec, 0u, NULL) == ERROR_INVALID_PARAMETER);
        bad_rec.wType = DNS_TYPE_A_VAL;
        bad_rec.wDataLength = 2u;
        CHECK(pAddA(ctx, &bad_rec, 0u, NULL) == ERROR_INVALID_PARAMETER);
        bad_rec.wDataLength = 4u;
        bad_rec.pNext = &bad_rec;
        CHECK(pAddA(ctx, &bad_rec, 0u, NULL) == ERROR_INVALID_PARAMETER);
    }

    /* -------------------------------------------------------------------
     * 2. DnsModifyRecordSet_{A,UTF8,W} (5-arg Win2000 ABI)
     * ------------------------------------------------------------------- */
    {
        CHECK(pModA(ctx, NULL, NULL, 0u, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pModUtf8(ctx, NULL, NULL, DNS_UPDATE_RESERVED_VAL, NULL) == ERROR_INVALID_PARAMETER);

        local_dns_a_64 r1;
        memset(&r1, 0, sizeof(r1));
        r1.pName = "mod115.guest.test";
        r1.wType = DNS_TYPE_A_VAL;
        r1.wDataLength = 4u;
        r1.Flags = make_flags(0u, 0u, DNS_CHARSET_ANSI_VAL);
        r1.dwTtl = 90u;
        r1.IpAddress = make_ip4(198, 51, 100, 1);

        /* pCurrentSet == NULL && pNewSet != NULL -> add */
        CHECK(pModA(ctx, NULL, &r1, 0u, odd_servers + 1) == ERROR_SUCCESS);
        int has = 0;
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "mod115.guest.test", make_ip4(198, 51, 100, 1), &has) == 1);
        CHECK(has == 1);

        /* Unique CAS via odd-aligned DnsModifyRecordSet_W (with trailing dot). */
        local_dns_a_64 cur_w, new_w;
        memset(&cur_w, 0, sizeof(cur_w));
        memset(&new_w, 0, sizeof(new_w));
        cur_w.pName = L"MOD115.GUEST.TEST.";
        cur_w.wType = DNS_TYPE_A_VAL;
        cur_w.wDataLength = 4u;
        cur_w.Flags = make_flags(0u, 0u, DNS_CHARSET_UNKNOWN_VAL);
        cur_w.IpAddress = make_ip4(198, 51, 100, 1);

        new_w = cur_w;
        new_w.IpAddress = make_ip4(198, 51, 100, 2);

        BYTE odd_cur[sizeof(local_dns_a_64) + 2];
        BYTE odd_new[sizeof(local_dns_a_64) + 2];
        memset(odd_cur, 0x44, sizeof(odd_cur));
        memset(odd_new, 0x77, sizeof(odd_new));
        memcpy(odd_cur + 1, &cur_w, sizeof(cur_w));
        memcpy(odd_new + 1, &new_w, sizeof(new_w));

        CHECK(pModW(ctx, odd_cur + 1, odd_new + 1, 0u, NULL) == ERROR_SUCCESS);
        CHECK(odd_cur[0] == 0x44u && odd_cur[sizeof(odd_cur) - 1] == 0x44u);
        CHECK(odd_new[0] == 0x77u && odd_new[sizeof(odd_new) - 1] == 0x77u);
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "mod115.guest.test", make_ip4(198, 51, 100, 2), &has) == 1);
        CHECK(has == 1);

        /* Stale unique CAS fails with NOT_UNIQUE; shared modify appends r3. */
        local_dns_a_64 r3 = r1;
        r3.Flags = make_flags(0u, 0u, DNS_CHARSET_UTF8_VAL);
        r3.IpAddress = make_ip4(198, 51, 100, 3);
        CHECK(pModUtf8(ctx, &r1, &r3, 0u, NULL) == DNS_ERR_NOT_UNIQUE_VAL);
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "mod115.guest.test", make_ip4(198, 51, 100, 2), &has) == 1);

        CHECK(pModUtf8(ctx, &r1, &r3, DNS_UPDATE_SHARED_VAL, NULL) == ERROR_SUCCESS);
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "mod115.guest.test", make_ip4(198, 51, 100, 3), &has) == 2);
        CHECK(has == 1);

        /* Mismatched owner names rejected. */
        local_dns_a_64 r_other = r3;
        r_other.pName = "other115.guest.test";
        CHECK(pModA(ctx, &r3, &r_other, 0u, NULL) == ERROR_INVALID_PARAMETER);

        /* pCurrentSet != NULL && pNewSet == NULL -> delete matching record only. */
        CHECK(pModW(ctx, odd_new + 1, NULL, 0u, NULL) == ERROR_SUCCESS);
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "mod115.guest.test", make_ip4(198, 51, 100, 3), &has) == 1);
        CHECK(has == 1);

        CHECK(pModUtf8(ctx, &r3, NULL, 0u, NULL) == ERROR_SUCCESS);
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "mod115.guest.test", 0u, NULL) == 0);
    }

    /* -------------------------------------------------------------------
     * 3. DnsUpdate (5-arg Win2000 ABI: RFC 2136 prereqs + updates)
     * ------------------------------------------------------------------- */
    {
        /* Non-null ppMsgRecv: unwritable -> INVALID_PARAMETER; writable -> NULL + NOT_SUPPORTED. */
        CHECK(pDnsUpdate(NULL, 0u, NULL, ctx, (void **)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);

        BYTE odd_msg_out[sizeof(void *) + 2];
        memset(odd_msg_out, 0xCC, sizeof(odd_msg_out));
        void *sentinel_ptr = (void *)(uintptr_t)0x12345678u;
        memcpy(odd_msg_out + 1, &sentinel_ptr, sizeof(void *));
        CHECK(pDnsUpdate(NULL, 0u, NULL, ctx, (void **)(void *)(odd_msg_out + 1)) == ERROR_NOT_SUPPORTED);
        void *after_ptr = (void *)(uintptr_t)1u;
        memcpy(&after_ptr, odd_msg_out + 1, sizeof(void *));
        CHECK(after_ptr == NULL);
        CHECK(odd_msg_out[0] == 0xCCu && odd_msg_out[sizeof(odd_msg_out) - 1] == 0xCCu);

        CHECK(pDnsUpdate(NULL, 0u, NULL, ctx, NULL) == ERROR_INVALID_PARAMETER);

        local_dns_a_64 u_add1;
        memset(&u_add1, 0, sizeof(u_add1));
        u_add1.pName = "upd115.guest.test";
        u_add1.wType = DNS_TYPE_A_VAL;
        u_add1.wDataLength = 4u;
        u_add1.Flags = make_flags(DNSREC_UPDATE_VAL, 0u, DNS_CHARSET_UTF8_VAL);
        u_add1.dwTtl = 90u;
        u_add1.IpAddress = make_ip4(203, 0, 113, 10);

        CHECK(pDnsUpdate(&u_add1, DNS_UPDATE_RESERVED_VAL, NULL, ctx, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pDnsUpdate(&u_add1, 0u, (void *)(uintptr_t)0x1000u, ctx, NULL) == ERROR_INVALID_PARAMETER);

        /* Section 0 and invalid prereq/update combinations -> ERROR_INVALID_DATA. */
        local_dns_a_64 bad_sec = u_add1;
        bad_sec.Flags = make_flags(0u, 0u, DNS_CHARSET_UTF8_VAL);
        CHECK(pDnsUpdate(&bad_sec, 0u, NULL, ctx, NULL) == ERROR_INVALID_DATA);

        local_dns_a_64 bad_pr = u_add1;
        bad_pr.Flags = make_flags(DNSREC_PREREQ_VAL, 1u, DNS_CHARSET_UTF8_VAL);
        CHECK(pDnsUpdate(&bad_pr, 0u, NULL, ctx, NULL) == ERROR_INVALID_DATA);

        local_dns_hdr_64 bad_empty_add;
        memset(&bad_empty_add, 0, sizeof(bad_empty_add));
        bad_empty_add.pName = "upd115.guest.test";
        bad_empty_add.wType = DNS_TYPE_A_VAL;
        bad_empty_add.wDataLength = 0u;
        bad_empty_add.Flags = make_flags(DNSREC_UPDATE_VAL, 0u, DNS_CHARSET_UTF8_VAL);
        CHECK(pDnsUpdate(&bad_empty_add, 0u, NULL, ctx, NULL) == ERROR_INVALID_DATA);

        /* Prereq NameInUse fails with NAME_ERROR and performs zero writes. */
        local_dns_hdr_64 pr_in_use;
        memset(&pr_in_use, 0, sizeof(pr_in_use));
        pr_in_use.pNext = &u_add1;
        pr_in_use.pName = "upd115.guest.test";
        pr_in_use.wType = DNS_TYPE_ANY_VAL;
        pr_in_use.wDataLength = 0u;
        pr_in_use.Flags = make_flags(DNSREC_PREREQ_VAL, 0u, DNS_CHARSET_UTF8_VAL);
        CHECK(pDnsUpdate(&pr_in_use, 0u, NULL, ctx, NULL) == DNS_ERR_NAME_ERROR_VAL);
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "upd115.guest.test", 0u, NULL) == 0);

        /* Prereq NameNotInUse + Add -> succeeds; repeat fails with YXDOMAIN. */
        local_dns_hdr_64 pr_not_in_use = pr_in_use;
        pr_not_in_use.Flags = make_flags(DNSREC_PREREQ_VAL, 1u, DNS_CHARSET_UTF8_VAL);
        CHECK(pDnsUpdate(&pr_not_in_use, 0u, NULL, ctx, NULL) == ERROR_SUCCESS);

        int has = 0;
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "upd115.guest.test", make_ip4(203, 0, 113, 10), &has) == 1);
        CHECK(has == 1);
        CHECK(pDnsUpdate(&pr_not_in_use, 0u, NULL, ctx, NULL) == DNS_ERR_YXDOMAIN_VAL);

        /* Exact RRset prereq + delete old + add new (Unicode flag) with readable opaque pNetworkInfo. */
        BYTE dummy_netinfo[32];
        memset(dummy_netinfo, 0, sizeof(dummy_netinfo));

        local_dns_a_64 u_add2;
        memset(&u_add2, 0, sizeof(u_add2));
        u_add2.pName = L"upd115.guest.test";
        u_add2.wType = DNS_TYPE_A_VAL;
        u_add2.wDataLength = 4u;
        u_add2.Flags = make_flags(DNSREC_UPDATE_VAL, 0u, DNS_CHARSET_UNICODE_VAL);
        u_add2.dwTtl = 90u;
        u_add2.IpAddress = make_ip4(203, 0, 113, 20);

        local_dns_a_64 u_del1 = u_add1;
        u_del1.pNext = &u_add2;
        u_del1.Flags = make_flags(DNSREC_UPDATE_VAL, 1u, DNS_CHARSET_UTF8_VAL);

        local_dns_a_64 pr_exact = u_add1;
        pr_exact.pNext = &u_del1;
        pr_exact.Flags = make_flags(DNSREC_PREREQ_VAL, 0u, DNS_CHARSET_UTF8_VAL);

        CHECK(pDnsUpdate(&pr_exact, 0u, dummy_netinfo, ctx, NULL) == ERROR_NOT_SUPPORTED);
        CHECK(pDnsUpdate(&pr_exact, 0u, NULL, ctx, NULL) == ERROR_SUCCESS);
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "upd115.guest.test", make_ip4(203, 0, 113, 20), &has) == 1);
        CHECK(has == 1);

        /* Visible through DnsQuery_W with NO_WIRE_QUERY. */
        void *q_w = NULL;
        CHECK(pQueryW(L"upd115.guest.test", DNS_TYPE_A_VAL, DNS_QUERY_NO_WIRE_VAL, NULL, &q_w, NULL) == ERROR_SUCCESS);
        CHECK(q_w != NULL);
        CHECK(((const local_dns_a_64 *)q_w)->IpAddress == make_ip4(203, 0, 113, 20));
        pFreeList(q_w, DNS_FREE_RECORD_LIST_VAL);

        /* Out-of-order section (UPDATE -> PREREQ) fails with ERROR_INVALID_DATA. */
        local_dns_hdr_64 pr_tail;
        memset(&pr_tail, 0, sizeof(pr_tail));
        pr_tail.pName = "upd115.guest.test";
        pr_tail.wType = DNS_TYPE_A_VAL;
        pr_tail.wDataLength = 0u;
        pr_tail.Flags = make_flags(DNSREC_PREREQ_VAL, 0u, DNS_CHARSET_UTF8_VAL);

        local_dns_hdr_64 upd_head = pr_tail;
        upd_head.pNext = &pr_tail;
        upd_head.Flags = make_flags(DNSREC_UPDATE_VAL, 1u, DNS_CHARSET_UTF8_VAL);
        CHECK(pDnsUpdate(&upd_head, 0u, NULL, ctx, NULL) == ERROR_INVALID_DATA);

        /* RrsetNotExists fails with YXRRSET; RrsetExists + DeleteRrset succeeds. */
        local_dns_hdr_64 pr_no_a = pr_tail;
        pr_no_a.Flags = make_flags(DNSREC_PREREQ_VAL, 1u, DNS_CHARSET_UTF8_VAL);
        CHECK(pDnsUpdate(&pr_no_a, 0u, NULL, ctx, NULL) == DNS_ERR_YXRRSET_VAL);

        local_dns_hdr_64 del_a_set = pr_tail;
        del_a_set.Flags = make_flags(DNSREC_UPDATE_VAL, 1u, DNS_CHARSET_UTF8_VAL);
        local_dns_hdr_64 pr_has_a = pr_tail;
        pr_has_a.pNext = &del_a_set;
        CHECK(pDnsUpdate(&pr_has_a, 0u, NULL, ctx, NULL) == ERROR_SUCCESS);
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "upd115.guest.test", 0u, NULL) == 0);
        CHECK(pDnsUpdate(&pr_has_a, 0u, NULL, ctx, NULL) == DNS_ERR_NXRRSET_VAL);

        /* Re-add and delete all RRsets at name via DNS_TYPE_ANY + DNSREC_DELETE. */
        CHECK(pDnsUpdate(&u_add1, 0u, NULL, ctx, NULL) == ERROR_SUCCESS);
        local_dns_hdr_64 del_all;
        memset(&del_all, 0, sizeof(del_all));
        del_all.pName = "upd115.guest.test";
        del_all.wType = DNS_TYPE_ANY_VAL;
        del_all.wDataLength = 0u;
        del_all.Flags = make_flags(DNSREC_UPDATE_VAL, 1u, DNS_CHARSET_UTF8_VAL);
        CHECK(pDnsUpdate(&del_all, 0u, NULL, ctx, NULL) == ERROR_SUCCESS);
        CHECK(query_a_count_and_check(pQueryA, pFreeList, "upd115.guest.test", 0u, NULL) == 0);
    }

    pRelCtx(ctx);
    HANDLE next_ctx = NULL;
    CHECK(pAcqCtx(0, NULL, &next_ctx) == ERROR_SUCCESS && next_ctx && next_ctx != ctx);
    CHECK(pUpdateTestW(ctx, L"expired.guest.test", 0u, NULL) == ERROR_INVALID_HANDLE);
    CHECK(pUpdateTestW(next_ctx, L"expired.guest.test", 0u, NULL) == ERROR_SUCCESS);
    pRelCtx(next_ctx);
    CHECK(pRemoveRegs() == ERROR_SUCCESS);
    CHECK(FreeLibrary(dns));
    puts("PASS zero_update115");
    return 0;
}
