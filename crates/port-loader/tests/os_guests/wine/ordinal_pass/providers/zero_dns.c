#undef _WIN32_WINNT
#include "check.h"
#include <windns.h>
#include <stddef.h>

_Static_assert(offsetof(DNS_RECORDA, Data) == 32, "DNS_RECORDA header size");
_Static_assert(offsetof(DNS_RECORDW, Data) == 32, "DNS_RECORDW header size");
_Static_assert(offsetof(DNS_TXT_DATAA, pStringArray) == 8, "DNS_TXT_DATAA string array offset");
_Static_assert(offsetof(IP4_ARRAY, AddrArray) == 4, "IP4_ARRAY AddrArray offset");

typedef DNS_STATUS (WINAPI *replace_set_fn)(void *, DWORD, HANDLE, void *, void *);
typedef DNS_STATUS (WINAPI *modify_set_fn)(void *, void *, DWORD, HANDLE, void *, void *);
typedef DNS_STATUS (WINAPI *update_test_a_fn)(HANDLE, LPCSTR, DWORD, void *);
typedef DNS_STATUS (WINAPI *update_test_w_fn)(HANDLE, LPCWSTR, DWORD, void *);
typedef DNS_STATUS (WINAPI *remove_regs_fn)(void);
typedef DNS_STATUS (WINAPI *acq_ctx_w_fn)(DWORD, void *, HANDLE *);
typedef void (WINAPI *rel_ctx_fn)(HANDLE);
typedef DNS_STATUS (WINAPI *query_a_fn)(LPCSTR, WORD, DWORD, void *, DNS_RECORDA **, void **);
typedef DNS_STATUS (WINAPI *query_w_fn)(LPCWSTR, WORD, DWORD, void *, DNS_RECORDW **, void **);
typedef void (WINAPI *rec_free_fn)(void *, DWORD);
typedef BOOL (WINAPI *cache_tbl_fn)(void **);

typedef struct {
    ULONG Version;
    LPCWSTR QueryName;
    WORD QueryType;
    ULONG64 QueryOptions;
    void *pDnsServerList;
    ULONG InterfaceIndex;
    void *pQueryCompletionCallback;
    void *pQueryContext;
} local_query_req;

typedef struct {
    ULONG Version;
    DNS_STATUS QueryStatus;
    ULONG64 QueryOptions;
    DNS_RECORDW *pQueryRecords;
    void *Reserved;
} local_query_res;

typedef DNS_STATUS (WINAPI *query_ex_fn)(const local_query_req *, local_query_res *, void *);

#define GET(type, var, symbol) \
    type var = (type)(void *)GetProcAddress(dns, #symbol); \
    CHECK(var)

static DWORD make_ip4(BYTE a, BYTE b, BYTE c, BYTE d) {
    BYTE raw[4] = { a, b, c, d };
    DWORD out = 0;
    memcpy(&out, raw, 4);
    return out;
}

static int count_records_a(const DNS_RECORDA *head, WORD expected_type) {
    int n = 0;
    for (const DNS_RECORDA *cur = head; cur != NULL; cur = cur->pNext) {
        if (expected_type == 0 || cur->wType == expected_type) {
            n++;
        }
    }
    return n;
}

static int has_ip4_a(const DNS_RECORDA *head, DWORD ip) {
    for (const DNS_RECORDA *cur = head; cur != NULL; cur = cur->pNext) {
        if (cur->wType == DNS_TYPE_A && cur->Data.A.IpAddress == ip) {
            return 1;
        }
    }
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dns = LoadLibraryW(L"dnsapi.dll");
    CHECK(dns);

    /* New providers replacing Wine 12 stubs */
    GET(replace_set_fn, replace_a, DnsReplaceRecordSet_A);
    GET(replace_set_fn, replace_u8, DnsReplaceRecordSet_UTF8);
    GET(replace_set_fn, replace_w, DnsReplaceRecordSet_W);
    GET(update_test_a_fn, update_test_a, DnsUpdateTest_A);
    GET(update_test_a_fn, update_test_u8, DnsUpdateTest_UTF8);
    GET(update_test_w_fn, update_test_w, DnsUpdateTest_W);
    GET(remove_regs_fn, remove_regs, DnsRemoveRegistrations);

    /* Existing/upgraded resolver and dynamic record-set APIs */
    GET(modify_set_fn, modify_a, DnsModifyRecordsInSet_A);
    GET(modify_set_fn, modify_u8, DnsModifyRecordsInSet_UTF8);
    GET(modify_set_fn, modify_w, DnsModifyRecordsInSet_W);
    GET(replace_set_fn, replace_std_w, DnsReplaceRecordSetW);
    GET(acq_ctx_w_fn, acq_ctx_w, DnsAcquireContextHandle_W);
    GET(rel_ctx_fn, rel_ctx, DnsReleaseContextHandle);
    GET(query_a_fn, query_a, DnsQuery_A);
    GET(query_a_fn, query_u8, DnsQuery_UTF8);
    GET(query_w_fn, query_w, DnsQuery_W);
    GET(query_ex_fn, query_ex, DnsQueryEx);
    GET(rec_free_fn, rec_free, DnsRecordListFree);
    GET(cache_tbl_fn, cache_tbl, DnsGetCacheDataTable);

    CHECK(remove_regs() == ERROR_SUCCESS);

    HANDLE ctx = NULL;
    CHECK(acq_ctx_w(0, NULL, &ctx) == ERROR_SUCCESS);
    CHECK(ctx != NULL);

    /* 1. Negative checks for DnsUpdateTest_{A,UTF8,W} */
    CHECK(update_test_a(NULL, NULL, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(update_test_u8(NULL, (LPCSTR)(uintptr_t)1, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(update_test_w(NULL, (LPCWSTR)(uintptr_t)1, 0, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(update_test_a(NULL, "", 0, NULL) == ERROR_INVALID_NAME);
    CHECK(update_test_u8(NULL, "bad..zero.test", 0, NULL) == ERROR_INVALID_NAME);
    CHECK(update_test_w(NULL, L"bad?.zero.test", 0, NULL) == DNS_ERROR_INVALID_NAME_CHAR);
    CHECK(update_test_a(NULL, "ok.zero.test", DNS_UPDATE_RESERVED, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(update_test_w(NULL, L"ok.zero.test", 0, (void *)(uintptr_t)1) == ERROR_INVALID_PARAMETER);

    /* Positive checks: valid unregistered name + unaligned IP4_ARRAY */
    BYTE odd_servers[10];
    memset(odd_servers, 0x5a, sizeof(odd_servers));
    DWORD srv_count = 1;
    DWORD srv_ip = make_ip4(127, 0, 0, 1);
    memcpy(odd_servers + 1, &srv_count, 4);
    memcpy(odd_servers + 5, &srv_ip, 4);
    CHECK(update_test_a(ctx, "svc.zero.test", 0, odd_servers + 1) == ERROR_SUCCESS);
    CHECK(update_test_u8(ctx, "SVC.ZERO.TEST.", 0, odd_servers + 1) == ERROR_SUCCESS);
    CHECK(update_test_w(ctx, L"svc.zero.test", 0, odd_servers + 1) == ERROR_SUCCESS);
    CHECK(odd_servers[0] == 0x5a && odd_servers[9] == 0x5a);

    /* Guest computer name already exists locally -> YXDOMAIN */
    WCHAR comp_w[128];
    DWORD comp_len = 128;
    CHECK(GetComputerNameW(comp_w, &comp_len));
    CHECK(update_test_w(ctx, comp_w, 0, NULL) == DNS_ERROR_RCODE_YXDOMAIN);

    /* 2. Negative checks for DnsReplaceRecordSet_{A,UTF8,W} & DnsModifyRecordsInSet_* */
    CHECK(replace_a(NULL, 0, ctx, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(replace_u8((void *)(uintptr_t)1, 0, ctx, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(replace_w((void *)(uintptr_t)1, 0, ctx, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(modify_w(NULL, NULL, 0, ctx, NULL, NULL) == ERROR_INVALID_PARAMETER);

    DNS_RECORDA bad_rec;
    memset(&bad_rec, 0, sizeof(bad_rec));
    bad_rec.pName = "svc.zero.test";
    bad_rec.wType = DNS_TYPE_A;
    bad_rec.wDataLength = 4;
    bad_rec.Data.A.IpAddress = make_ip4(192, 0, 2, 1);
    CHECK(replace_a(&bad_rec, DNS_UPDATE_RESERVED, ctx, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(replace_a(&bad_rec, 0, ctx, NULL, (void *)(uintptr_t)1) == ERROR_INVALID_PARAMETER);
    CHECK(replace_a(&bad_rec, 0, ctx, (void *)(uintptr_t)1, NULL) == ERROR_INVALID_PARAMETER);

    bad_rec.wType = DNS_TYPE_ANY;
    CHECK(replace_a(&bad_rec, 0, ctx, NULL, NULL) == ERROR_INVALID_PARAMETER);
    bad_rec.wType = DNS_TYPE_A;
    bad_rec.wDataLength = 2; /* truncated A RDATA */
    CHECK(replace_a(&bad_rec, 0, ctx, NULL, NULL) == ERROR_INVALID_PARAMETER);
    bad_rec.wDataLength = 4;
    bad_rec.pNext = &bad_rec; /* self cycle */
    CHECK(replace_a(&bad_rec, 0, ctx, NULL, NULL) == ERROR_INVALID_PARAMETER);

    /* Mismatched owner names in one set must fail */
    DNS_RECORDA m1, m2;
    memset(&m1, 0, sizeof(m1));
    memset(&m2, 0, sizeof(m2));
    m1.pNext = &m2;
    m1.pName = "one.zero.test";
    m1.wType = DNS_TYPE_A;
    m1.wDataLength = 4;
    m1.Data.A.IpAddress = make_ip4(192, 0, 2, 1);
    m2.pName = "two.zero.test";
    m2.wType = DNS_TYPE_A;
    m2.wDataLength = 4;
    m2.Data.A.IpAddress = make_ip4(192, 0, 2, 2);
    CHECK(replace_a(&m1, 0, ctx, NULL, NULL) == ERROR_INVALID_PARAMETER);

    /* 3. Register A record via unaligned DnsReplaceRecordSet_W -> visible to DnsQuery & DnsUpdateTest */
    WCHAR svc_name_w[] = L"svc.zero.test.";
    DNS_RECORDW rec_w1;
    memset(&rec_w1, 0, sizeof(rec_w1));
    rec_w1.pName = svc_name_w;
    rec_w1.wType = DNS_TYPE_A;
    rec_w1.wDataLength = 4;
    rec_w1.dwTtl = 120;
    rec_w1.Data.A.IpAddress = make_ip4(192, 0, 2, 11);

    BYTE odd_rec[sizeof(DNS_RECORDW) + 2];
    memset(odd_rec, 0x33, sizeof(odd_rec));
    memcpy(odd_rec + 1, &rec_w1, sizeof(rec_w1));
    CHECK(replace_w(odd_rec + 1, 0, ctx, odd_servers + 1, NULL) == ERROR_SUCCESS);
    CHECK(odd_rec[0] == 0x33 && odd_rec[sizeof(odd_rec) - 1] == 0x33);

    /* Collision check flips to YXDOMAIN across A / UTF8 / W */
    CHECK(update_test_a(ctx, "svc.zero.test", 0, NULL) == DNS_ERROR_RCODE_YXDOMAIN);
    CHECK(update_test_u8(ctx, "SVC.ZERO.TEST.", 0, NULL) == DNS_ERROR_RCODE_YXDOMAIN);
    CHECK(update_test_w(ctx, L"svc.zero.test", 0, NULL) == DNS_ERROR_RCODE_YXDOMAIN);

    /* Query via DnsQuery_W and DnsQueryEx with NO_WIRE_QUERY */
    DNS_RECORDW *q_w = NULL;
    CHECK(query_w(L"svc.zero.test", DNS_TYPE_A, DNS_QUERY_NO_WIRE_QUERY, NULL, &q_w, NULL) == ERROR_SUCCESS);
    CHECK(q_w != NULL && q_w->wType == DNS_TYPE_A && q_w->Data.A.IpAddress == make_ip4(192, 0, 2, 11));
    CHECK(q_w->pNext == NULL);
    rec_free(q_w, DnsFreeRecordList);

    local_query_req qreq;
    local_query_res qres;
    memset(&qreq, 0, sizeof(qreq));
    memset(&qres, 0, sizeof(qres));
    qreq.Version = 1;
    qreq.QueryName = L"SVC.ZERO.TEST.";
    qreq.QueryType = DNS_TYPE_A;
    qreq.QueryOptions = DNS_QUERY_NO_WIRE_QUERY;
    CHECK(query_ex(&qreq, &qres, NULL) == ERROR_SUCCESS);
    CHECK(qres.QueryStatus == ERROR_SUCCESS && qres.pQueryRecords != NULL);
    CHECK(qres.pQueryRecords->Data.A.IpAddress == make_ip4(192, 0, 2, 11));
    rec_free(qres.pQueryRecords, DnsFreeRecordList);

    /* 4. Add second A record via DnsModifyRecordsInSet_A, then replace 1st with 3rd via DnsModifyRecordsInSet_W */
    DNS_RECORDA rec_a2;
    memset(&rec_a2, 0, sizeof(rec_a2));
    rec_a2.pName = "svc.zero.test";
    rec_a2.wType = DNS_TYPE_A;
    rec_a2.wDataLength = 4;
    rec_a2.dwTtl = 60;
    rec_a2.Data.A.IpAddress = make_ip4(192, 0, 2, 22);
    CHECK(modify_a(&rec_a2, NULL, 0, ctx, NULL, NULL) == ERROR_SUCCESS);

    DNS_RECORDA *q_a = NULL;
    CHECK(query_a("svc.zero.test", DNS_TYPE_A, DNS_QUERY_NO_WIRE_QUERY, NULL, &q_a, NULL) == ERROR_SUCCESS);
    CHECK(count_records_a(q_a, DNS_TYPE_A) == 2);
    CHECK(has_ip4_a(q_a, make_ip4(192, 0, 2, 11)) && has_ip4_a(q_a, make_ip4(192, 0, 2, 22)));
    rec_free(q_a, DnsFreeRecordList);

    DNS_RECORDW rec_w3;
    memset(&rec_w3, 0, sizeof(rec_w3));
    rec_w3.pName = svc_name_w;
    rec_w3.wType = DNS_TYPE_A;
    rec_w3.wDataLength = 4;
    rec_w3.dwTtl = 90;
    rec_w3.Data.A.IpAddress = make_ip4(192, 0, 2, 33);
    CHECK(modify_w(&rec_w3, &rec_w1, 0, ctx, NULL, NULL) == ERROR_SUCCESS);

    q_a = NULL;
    CHECK(query_u8("svc.zero.test", DNS_TYPE_A, DNS_QUERY_NO_WIRE_QUERY, NULL, &q_a, NULL) == ERROR_SUCCESS);
    CHECK(count_records_a(q_a, DNS_TYPE_A) == 2);
    CHECK(!has_ip4_a(q_a, make_ip4(192, 0, 2, 11)));
    CHECK(has_ip4_a(q_a, make_ip4(192, 0, 2, 22)) && has_ip4_a(q_a, make_ip4(192, 0, 2, 33)));
    rec_free(q_a, DnsFreeRecordList);

    /* 5. Register TXT record with underscore SRV-style name via DnsReplaceRecordSet_UTF8 */
    DNS_RECORDA txt_rec;
    memset(&txt_rec, 0, sizeof(txt_rec));
    txt_rec.pName = "_app._tcp.zero.test";
    txt_rec.wType = DNS_TYPE_TEXT;
    txt_rec.wDataLength = (WORD)DNS_TEXT_RECORD_LENGTH(1);
    txt_rec.dwTtl = 300;
    txt_rec.Data.TXT.dwStringCount = 1;
    txt_rec.Data.TXT.pStringArray[0] = "role=guest-local";
    CHECK(replace_u8(&txt_rec, 0, ctx, NULL, NULL) == ERROR_SUCCESS);

    q_w = NULL;
    CHECK(query_w(L"_app._tcp.zero.test", DNS_TYPE_TEXT, DNS_QUERY_NO_WIRE_QUERY, NULL, &q_w, NULL) == ERROR_SUCCESS);
    CHECK(q_w != NULL && q_w->wType == DNS_TYPE_TEXT && q_w->Data.TXT.dwStringCount == 1);
    CHECK(wcscmp(q_w->Data.TXT.pStringArray[0], L"role=guest-local") == 0);
    rec_free(q_w, DnsFreeRecordList);

    /* Also register SRV record on svc.zero.test via DnsReplaceRecordSet_A and verify DNS_TYPE_ANY */
    DNS_RECORDA srv_rec;
    memset(&srv_rec, 0, sizeof(srv_rec));
    srv_rec.pName = "svc.zero.test";
    srv_rec.wType = DNS_TYPE_SRV;
    srv_rec.wDataLength = sizeof(DNS_SRV_DATAA);
    srv_rec.dwTtl = 180;
    srv_rec.Data.SRV.pNameTarget = "target.zero.test";
    srv_rec.Data.SRV.wPriority = 10;
    srv_rec.Data.SRV.wWeight = 20;
    srv_rec.Data.SRV.wPort = 8443;
    CHECK(replace_a(&srv_rec, 0, ctx, NULL, NULL) == ERROR_SUCCESS);

    q_a = NULL;
    CHECK(query_a("svc.zero.test", DNS_TYPE_ANY, DNS_QUERY_NO_WIRE_QUERY, NULL, &q_a, NULL) == ERROR_SUCCESS);
    CHECK(count_records_a(q_a, DNS_TYPE_A) == 2 && count_records_a(q_a, DNS_TYPE_SRV) == 1);
    rec_free(q_a, DnsFreeRecordList);

    /* 6. Delete A RRset via empty-RDATA sentinel in DnsReplaceRecordSet_A (SRV remains) */
    DNS_RECORDA del_a;
    memset(&del_a, 0, sizeof(del_a));
    del_a.pName = "svc.zero.test";
    del_a.wType = DNS_TYPE_A;
    del_a.wDataLength = 0;
    CHECK(replace_a(&del_a, 0, ctx, NULL, NULL) == ERROR_SUCCESS);

    q_a = (DNS_RECORDA *)(uintptr_t)0xdead;
    CHECK(query_a("svc.zero.test", DNS_TYPE_A, DNS_QUERY_NO_WIRE_QUERY, NULL, &q_a, NULL) == DNS_INFO_NO_RECORDS);
    CHECK(q_a == NULL);
    /* SRV still registered -> DnsUpdateTest still returns YXDOMAIN */
    CHECK(update_test_a(ctx, "svc.zero.test", 0, NULL) == DNS_ERROR_RCODE_YXDOMAIN);

    /* Delete SRV via DnsReplaceRecordSetW NULL pNameTarget sentinel -> flips back to ERROR_SUCCESS */
    DNS_RECORDW del_srv;
    memset(&del_srv, 0, sizeof(del_srv));
    del_srv.pName = svc_name_w;
    del_srv.wType = DNS_TYPE_SRV;
    del_srv.wDataLength = sizeof(DNS_SRV_DATAW);
    del_srv.Data.SRV.pNameTarget = NULL;
    CHECK(replace_std_w(&del_srv, 0, ctx, NULL, NULL) == ERROR_SUCCESS);
    CHECK(update_test_w(ctx, L"svc.zero.test", 0, NULL) == ERROR_SUCCESS);

    /* 7. DnsModifyRecordsInSet_UTF8 add + DnsRemoveRegistrations clears store & cache */
    DNS_RECORDA cleanup_rec;
    memset(&cleanup_rec, 0, sizeof(cleanup_rec));
    cleanup_rec.pName = "cleanup.zero.test";
    cleanup_rec.wType = DNS_TYPE_A;
    cleanup_rec.wDataLength = 4;
    cleanup_rec.dwTtl = 60;
    cleanup_rec.Data.A.IpAddress = make_ip4(198, 51, 100, 7);
    CHECK(modify_u8(&cleanup_rec, NULL, 0, ctx, NULL, NULL) == ERROR_SUCCESS);
    CHECK(update_test_u8(ctx, "cleanup.zero.test", 0, NULL) == DNS_ERROR_RCODE_YXDOMAIN);

    q_a = NULL;
    CHECK(query_a("cleanup.zero.test", DNS_TYPE_A, DNS_QUERY_NO_WIRE_QUERY, NULL, &q_a, NULL) == ERROR_SUCCESS);
    CHECK(q_a != NULL && q_a->Data.A.IpAddress == make_ip4(198, 51, 100, 7));
    rec_free(q_a, DnsFreeRecordList);

    CHECK(remove_regs() == ERROR_SUCCESS);
    CHECK(update_test_u8(ctx, "cleanup.zero.test", 0, NULL) == ERROR_SUCCESS);
    CHECK(update_test_w(ctx, L"_app._tcp.zero.test", 0, NULL) == ERROR_SUCCESS);
    q_a = NULL;
    CHECK(query_a("cleanup.zero.test", DNS_TYPE_A, DNS_QUERY_NO_WIRE_QUERY, NULL, &q_a, NULL) == DNS_INFO_NO_RECORDS);
    CHECK(q_a == NULL);
    void *tbl = (void *)(uintptr_t)0xdead;
    CHECK(cache_tbl(&tbl) == FALSE && tbl == NULL);

    rel_ctx(ctx);
    puts("PASS zero_dns");
    return 0;
}
