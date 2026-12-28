// Dynamic Win64 guest test for retail-verified guest-local dnsapi.dll exports:
//   DnsFindAuthoritativeZone (Win10 ord #43 RVA 0x40ff0; Win11 ord #75 RVA 0x963f0)
//   DnsNotifyResolver        (Win10 ord #85 RVA 0x21880; Win11 ord #158 RVA 0x78d10)
//   DnsApiHeapReset          (Win10 ord #15 RVA 0x3f5e0; Win2k _DnsApiHeapReset@12)
// Skipped Win2000-only void no-ops: DnsEnableBNodeResolverThread, DnsDisableBNodeResolverThread.
// Strictly guest-local SOA/NS/A records, guest SCM services, and guest heap callbacks:
// zero wire DNS packets, zero host mutations.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define GET(lib, type, name)                                        \
    type p##name = (type)(void *)GetProcAddress((lib), #name);      \
    CHECK(p##name != NULL)

#define Z_PAGE_STRIDE                     0x4000u
#define Z_DNS_TYPE_A                      0x0001u
#define Z_DNS_TYPE_NS                     0x0002u
#define Z_DNS_TYPE_SOA                    0x0006u
#define Z_DNS_QUERY_NO_WIRE               0x00000010u
#define Z_DNS_FREE_FLAT                   0u
#define Z_DNS_FREE_RECORD_LIST            1u
#define Z_DNS_FREE_XP_NETINFO             0x20001u
#define Z_DNS_SECTION_ANSWER              1u
#define Z_DNS_CHARSET_UTF8                2u
#define Z_DNS_ERR_SERVER_FAILURE          9002L

#define Z_SC_MANAGER_ALL_ACCESS           0x000F003Fu
#define Z_SERVICE_ALL_ACCESS              0x000F01FFu
#define Z_SERVICE_WIN32_OWN_PROCESS       0x00000010u
#define Z_SERVICE_DEMAND_START            0x00000003u
#define Z_SERVICE_ERROR_NORMAL            0x00000001u
#define Z_SERVICE_RUNNING                 0x00000004u
#define Z_SERVICE_ACCEPT_STOP             0x00000001u
#define Z_SERVICE_CONTROL_PARAMCHANGE     0x00000006u

#define Z_HKEY_LOCAL_MACHINE              ((HKEY)(ULONG_PTR)0x80000002u)
#define Z_KEY_WRITE                       0x00020006u
#define Z_REG_OPTION_VOLATILE             0x00000001u

typedef void *(WINAPI *Z_DNS_ALLOC_FN)(SIZE_T);
typedef void *(WINAPI *Z_DNS_REALLOC_FN)(void *, SIZE_T);
typedef void  (WINAPI *Z_DNS_FREE_FN)(void *);

typedef LONG  (WINAPI *fn_DnsFindAuthoritativeZone)(LPCSTR, DWORD, void *, void **);
typedef void  (WINAPI *fn_DnsNotifyResolver)(DWORD, void *);
typedef void  (WINAPI *fn_DnsApiHeapReset)(Z_DNS_ALLOC_FN, Z_DNS_REALLOC_FN, Z_DNS_FREE_FN);

typedef LONG  (WINAPI *fn_DnsAcquireContextHandle_A)(DWORD, void *, HANDLE *);
typedef void  (WINAPI *fn_DnsReleaseContextHandle)(HANDLE);
typedef LONG  (WINAPI *fn_DnsModifyRecordsInSet_A)(void *, void *, DWORD, HANDLE, void *, void *);
typedef LONG  (WINAPI *fn_DnsRemoveRegistrations)(void);
typedef LONG  (WINAPI *fn_DnsQuery_A)(LPCSTR, WORD, DWORD, void *, void **, void **);
typedef BOOL  (WINAPI *fn_DnsGetCacheDataTable)(void **);
typedef void  (WINAPI *fn_DnsFlushResolverCache)(void);
typedef void *(WINAPI *fn_DnsAllocateRecord)(USHORT);
typedef void  (WINAPI *fn_DnsFree)(void *, DWORD);
typedef void  (WINAPI *fn_DnsRecordListFree)(void *, DWORD);

typedef struct {
    DWORD dwServiceType;
    DWORD dwCurrentState;
    DWORD dwControlsAccepted;
    DWORD dwWin32ExitCode;
    DWORD dwServiceSpecificExitCode;
    DWORD dwCheckPoint;
    DWORD dwWaitHint;
} Z_SERVICE_STATUS;

typedef HANDLE (WINAPI *fn_OpenSCManagerW)(LPCWSTR, LPCWSTR, DWORD);
typedef HANDLE (WINAPI *fn_CreateServiceW)(
    HANDLE, LPCWSTR, LPCWSTR, DWORD, DWORD, DWORD, DWORD,
    LPCWSTR, LPCWSTR, LPDWORD, LPCWSTR, LPCWSTR, LPCWSTR);
typedef BOOL   (WINAPI *fn_DeleteService)(HANDLE);
typedef BOOL   (WINAPI *fn_CloseServiceHandle)(HANDLE);
typedef HANDLE (WINAPI *fn_RegisterServiceCtrlHandlerExW)(LPCWSTR, void *, LPVOID);
typedef BOOL   (WINAPI *fn_SetServiceStatus)(HANDLE, const Z_SERVICE_STATUS *);
typedef LONG   (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
typedef LONG   (WINAPI *fn_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LONG   (WINAPI *fn_RegCloseKey)(HKEY);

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
} z_dns_a_64;

typedef struct {
    void       *pNext;
    const void *pName;
    WORD        wType;
    WORD        wDataLength;
    DWORD       Flags;
    DWORD       dwTtl;
    DWORD       dwReserved;
    const void *pNameHost;
} z_dns_ns_64;

typedef struct {
    void       *pNext;
    const void *pName;
    WORD        wType;
    WORD        wDataLength;
    DWORD       Flags;
    DWORD       dwTtl;
    DWORD       dwReserved;
    const void *pNamePrimaryServer;
    const void *pNameAdministrator;
    DWORD       dwSerialNo;
    DWORD       dwRefresh;
    DWORD       dwRetry;
    DWORD       dwExpire;
    DWORD       dwDefaultTtl;
    DWORD       _pad;
} z_dns_soa_64;

typedef struct {
    DWORD reserved0;
    DWORD priority;
    DWORD ipAddress;
    DWORD reserved1[3];
} z_xp_server_info_64;

typedef struct {
    char  *pszAdapterGuidName;
    char  *pszAdapterDomain;
    void  *pAdapterIPAddresses;
    void  *pAdapterIPSubnetMasks;
    DWORD  Status;
    DWORD  InfoFlags;
    DWORD  ReturnFlags;
    DWORD  IpLastSend;
    DWORD  reserved0;
    DWORD  reserved1;
    DWORD  cServerCount;
    DWORD  cTotalListSize;
} z_xp_adapter_hdr_64;

typedef struct {
    char    *pszDomainOrZoneName;
    uint64_t reserved[4];
} z_xp_search_list_64;

typedef struct {
    void  *pNext;
    char  *pszDomainName;
    void  *pSearchList;
    DWORD  TimeStamp;
    DWORD  InfoFlags;
    DWORD  Tag;
    DWORD  ReturnFlags;
    DWORD  cAdapterCount;
    DWORD  cMaxCount;
} z_xp_netinfo_hdr_64;

_Static_assert(sizeof(z_dns_soa_64) == 72, "DNS_SOA record size");
_Static_assert(offsetof(z_dns_soa_64, pNamePrimaryServer) == 32, "SOA primary offset");
_Static_assert(offsetof(z_dns_soa_64, dwSerialNo) == 48, "SOA serial offset");
_Static_assert(sizeof(z_xp_server_info_64) == 0x18, "XP_SERVER_INFO size");
_Static_assert(offsetof(z_xp_server_info_64, ipAddress) == 0x08, "XP_SERVER_INFO ip offset");
_Static_assert(sizeof(z_xp_adapter_hdr_64) == 0x40, "XP_ADAPTER header size");
_Static_assert(offsetof(z_xp_adapter_hdr_64, pszAdapterDomain) == 0x08, "XP_ADAPTER domain offset");
_Static_assert(offsetof(z_xp_adapter_hdr_64, cServerCount) == 0x38, "XP_ADAPTER count offset");
_Static_assert(sizeof(z_xp_search_list_64) == 0x28, "XP_SEARCH_LIST size");
_Static_assert(sizeof(z_xp_netinfo_hdr_64) == 0x30, "XP_NETINFO header size");
_Static_assert(offsetof(z_xp_netinfo_hdr_64, pSearchList) == 0x10, "XP_NETINFO search offset");
_Static_assert(offsetof(z_xp_netinfo_hdr_64, cAdapterCount) == 0x28, "XP_NETINFO count offset");

static DWORD make_flags(DWORD section, DWORD del, DWORD charset) {
    return (section & 0x3u) | ((del & 0x1u) << 2) | ((charset & 0x3u) << 3);
}

static DWORD make_ip4(BYTE a, BYTE b, BYTE c, BYTE d) {
    BYTE raw[4] = { a, b, c, d };
    DWORD out = 0;
    memcpy(&out, raw, 4);
    return out;
}

static uintptr_t rd_ptr(const void *base, size_t off) {
    uintptr_t v = 0;
    memcpy(&v, (const BYTE *)base + off, sizeof(v));
    return v;
}

static DWORD rd_u32(const void *base, size_t off) {
    DWORD v = 0;
    memcpy(&v, (const BYTE *)base + off, sizeof(v));
    return v;
}

static int seed_a(fn_DnsModifyRecordsInSet_A pMod, HANDLE ctx, const char *name, DWORD ip) {
    z_dns_a_64 rec;
    memset(&rec, 0, sizeof(rec));
    rec.pName = name;
    rec.wType = Z_DNS_TYPE_A;
    rec.wDataLength = 4u;
    rec.Flags = make_flags(Z_DNS_SECTION_ANSWER, 0u, Z_DNS_CHARSET_UTF8);
    rec.dwTtl = 300u;
    rec.IpAddress = ip;
    return pMod(&rec, NULL, 0u, ctx, NULL, NULL) == ERROR_SUCCESS;
}

static int seed_ns(fn_DnsModifyRecordsInSet_A pMod, HANDLE ctx, const char *zone, const char *host) {
    z_dns_ns_64 rec;
    memset(&rec, 0, sizeof(rec));
    rec.pName = zone;
    rec.wType = Z_DNS_TYPE_NS;
    rec.wDataLength = 8u;
    rec.Flags = make_flags(Z_DNS_SECTION_ANSWER, 0u, Z_DNS_CHARSET_UTF8);
    rec.dwTtl = 300u;
    rec.pNameHost = host;
    return pMod(&rec, NULL, 0u, ctx, NULL, NULL) == ERROR_SUCCESS;
}

static int seed_soa(
    fn_DnsModifyRecordsInSet_A pMod,
    HANDLE ctx,
    const char *zone,
    const char *primary,
    const char *admin
) {
    z_dns_soa_64 rec;
    memset(&rec, 0, sizeof(rec));
    rec.pName = zone;
    rec.wType = Z_DNS_TYPE_SOA;
    rec.wDataLength = 40u;
    rec.Flags = make_flags(Z_DNS_SECTION_ANSWER, 0u, Z_DNS_CHARSET_UTF8);
    rec.dwTtl = 300u;
    rec.pNamePrimaryServer = primary;
    rec.pNameAdministrator = admin;
    rec.dwSerialNo = 2026121401u;
    rec.dwRefresh = 900u;
    rec.dwRetry = 600u;
    rec.dwExpire = 86400u;
    rec.dwDefaultTtl = 300u;
    return pMod(&rec, NULL, 0u, ctx, NULL, NULL) == ERROR_SUCCESS;
}

// =========================================================================
// Guest SCM handler callbacks for DnsNotifyResolver
// =========================================================================
static fn_DnsNotifyResolver g_pNotify = NULL;
static fn_DnsFindAuthoritativeZone g_pFaz = NULL;
static fn_DnsFree g_pDnsFree = NULL;

static volatile DWORD g_dnscache_hits = 0u;
static volatile DWORD g_dnscache_ctrl = 0u;
static volatile DWORD g_dnscache_reenter = 0u;
static volatile LONG  g_dnscache_inner_faz = -1;
static volatile DWORD g_dns_svc_hits = 0u;
static volatile DWORD g_dns_svc_ctrl = 0u;

static DWORD WINAPI guest_dnscache_handler(DWORD ctrl, DWORD ev_type, LPVOID ev_data, LPVOID ctx) {
    (void)ev_type;
    (void)ev_data;
    (void)ctx;
    g_dnscache_hits = g_dnscache_hits + 1u;
    g_dnscache_ctrl = ctrl;
    if (g_dnscache_reenter != 0u) {
        g_dnscache_reenter = 0u;
        // Re-entrant notify + FAZ inside SCM callback must not deadlock or recurse infinitely.
        if (g_pNotify != NULL) {
            g_pNotify(0u, NULL);
            g_pNotify(0u, NULL);
        }
        if (g_pFaz != NULL && g_pDnsFree != NULL) {
            void *inner = NULL;
            g_dnscache_inner_faz = g_pFaz("app.corp.zone137.test", 0u, NULL, &inner);
            if (inner != NULL) {
                g_pDnsFree(inner, Z_DNS_FREE_XP_NETINFO);
            }
        }
    }
    return ERROR_SUCCESS;
}

static DWORD WINAPI guest_dns_server_handler(DWORD ctrl, DWORD ev_type, LPVOID ev_data, LPVOID ctx) {
    (void)ev_type;
    (void)ev_data;
    (void)ctx;
    g_dns_svc_hits = g_dns_svc_hits + 1u;
    g_dns_svc_ctrl = ctrl;
    return ERROR_SUCCESS;
}

// =========================================================================
// Guest custom heap allocator callbacks for DnsApiHeapReset
// =========================================================================
static BYTE   g_arena[65536];
static size_t g_arena_pos = 0u;
static volatile DWORD     g_alloc_hits = 0u;
static volatile DWORD     g_free_hits = 0u;
static volatile uintptr_t g_last_freed = 0u;
static volatile DWORD     g_odd_alloc = 0u;
static volatile DWORD     g_alloc_reenter = 0u;
static volatile LONG      g_alloc_inner_rc = -1;
static volatile uintptr_t g_rogue_ptr = 0u;

static void *WINAPI guest_dns_alloc(SIZE_T size) {
    g_alloc_hits = g_alloc_hits + 1u;
    if (g_alloc_reenter != 0u) {
        g_alloc_reenter = 0u;
        if (g_pFaz != NULL && g_pDnsFree != NULL) {
            void *inner = NULL;
            g_alloc_inner_rc = g_pFaz("reenter.corp.zone137.test", 0u, NULL, &inner);
            if (inner != NULL) {
                g_pDnsFree(inner, Z_DNS_FREE_XP_NETINFO);
            }
        }
    }
    size_t req = size ? (size_t)size : 1u;
    uintptr_t cur_addr = (uintptr_t)&g_arena[g_arena_pos];
    size_t bump = g_odd_alloc
        ? ((cur_addr & 1u) ? 0u : 1u)
        : (size_t)((8u - (cur_addr & 7u)) & 7u);
    size_t start = g_arena_pos + bump;
    if (start + req + 16u > sizeof(g_arena)) {
        return NULL;
    }
    g_arena_pos = start + req + 16u;
    return &g_arena[start];
}

static void *WINAPI guest_dns_realloc(void *ptr, SIZE_T new_size) {
    void *fresh = guest_dns_alloc(new_size);
    if (fresh != NULL && ptr != NULL) {
        size_t n = new_size < 64u ? (size_t)new_size : 64u;
        memcpy(fresh, ptr, n);
    }
    return fresh;
}

static void WINAPI guest_dns_free(void *ptr) {
    g_free_hits = g_free_hits + 1u;
    g_last_freed = (uintptr_t)ptr;
}

static void *WINAPI guest_oom_alloc(SIZE_T size) {
    (void)size;
    g_alloc_hits = g_alloc_hits + 1u;
    return NULL;
}

static void *WINAPI guest_rogue_alloc(SIZE_T size) {
    (void)size;
    g_alloc_hits = g_alloc_hits + 1u;
    return (void *)g_rogue_ptr;
}

static int ptr_in_arena(const void *p) {
    uintptr_t a = (uintptr_t)p;
    uintptr_t lo = (uintptr_t)&g_arena[0];
    uintptr_t hi = (uintptr_t)&g_arena[sizeof(g_arena)];
    return a >= lo && a < hi;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dns = LoadLibraryW(L"dnsapi.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && dns != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(dns) && is_port_builtin(adv));

    // Direct candidate probes first.
    GET(dns, fn_DnsFindAuthoritativeZone, DnsFindAuthoritativeZone);
    CHECK(pDnsFindAuthoritativeZone("host.corp.zone137.test", 0u, NULL, NULL) == ERROR_INVALID_PARAMETER);
    GET(dns, fn_DnsNotifyResolver, DnsNotifyResolver);
    GET(dns, fn_DnsApiHeapReset, DnsApiHeapReset);

    // Supporting dnsapi and advapi32 imports.
    GET(dns, fn_DnsAcquireContextHandle_A, DnsAcquireContextHandle_A);
    GET(dns, fn_DnsReleaseContextHandle, DnsReleaseContextHandle);
    GET(dns, fn_DnsModifyRecordsInSet_A, DnsModifyRecordsInSet_A);
    GET(dns, fn_DnsRemoveRegistrations, DnsRemoveRegistrations);
    GET(dns, fn_DnsQuery_A, DnsQuery_A);
    GET(dns, fn_DnsGetCacheDataTable, DnsGetCacheDataTable);
    GET(dns, fn_DnsFlushResolverCache, DnsFlushResolverCache);
    GET(dns, fn_DnsAllocateRecord, DnsAllocateRecord);
    GET(dns, fn_DnsFree, DnsFree);
    GET(dns, fn_DnsRecordListFree, DnsRecordListFree);

    GET(adv, fn_OpenSCManagerW, OpenSCManagerW);
    GET(adv, fn_CreateServiceW, CreateServiceW);
    GET(adv, fn_DeleteService, DeleteService);
    GET(adv, fn_CloseServiceHandle, CloseServiceHandle);
    GET(adv, fn_RegisterServiceCtrlHandlerExW, RegisterServiceCtrlHandlerExW);
    GET(adv, fn_SetServiceStatus, SetServiceStatus);
    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegDeleteKeyW, RegDeleteKeyW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    g_pNotify = pDnsNotifyResolver;
    g_pFaz = pDnsFindAuthoritativeZone;
    g_pDnsFree = pDnsFree;

    // 0x4000-stride guard pages: NOACCESS, READONLY, and RW+NOACCESS straddle pair.
    BYTE *noaccess_page = (BYTE *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    BYTE *ro_page = (BYTE *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *straddle = (BYTE *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(noaccess_page != NULL && ro_page != NULL && straddle != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(straddle + Z_PAGE_STRIDE, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    CHECK(pDnsRemoveRegistrations() == ERROR_SUCCESS);
    pDnsFlushResolverCache();

    // =========================================================================
    // 1. DnsFindAuthoritativeZone: guards, negatives, and local SOA/NS/A paths
    // =========================================================================
    CHECK(pDnsFindAuthoritativeZone("host.corp.zone137.test", 0u, NULL, (void **)(void *)noaccess_page) == ERROR_INVALID_PARAMETER);
    CHECK(pDnsFindAuthoritativeZone("host.corp.zone137.test", 0u, NULL, (void **)(void *)ro_page) == ERROR_INVALID_PARAMETER);
    CHECK(pDnsFindAuthoritativeZone(
        "host.corp.zone137.test", 0u, NULL,
        (void **)(void *)(straddle + Z_PAGE_STRIDE - 4u)) == ERROR_INVALID_PARAMETER);

    void *net = (void *)(uintptr_t)0x1234u;
    CHECK(pDnsFindAuthoritativeZone(NULL, 0u, NULL, &net) == Z_DNS_ERR_SERVER_FAILURE);
    CHECK(net == NULL);

    net = (void *)(uintptr_t)0x1234u;
    CHECK(pDnsFindAuthoritativeZone((LPCSTR)noaccess_page, 0u, NULL, &net) == ERROR_INVALID_PARAMETER);
    CHECK(net == NULL);

    BYTE *edge_name = straddle + Z_PAGE_STRIDE - 3u;
    memcpy(edge_name, "abc", 3u);
    net = (void *)(uintptr_t)0x1234u;
    CHECK(pDnsFindAuthoritativeZone((LPCSTR)edge_name, 0u, NULL, &net) == ERROR_INVALID_PARAMETER);
    CHECK(net == NULL);

    net = (void *)(uintptr_t)0x1234u;
    CHECK(pDnsFindAuthoritativeZone("host.corp.zone137.test", 0u, noaccess_page, &net) == ERROR_INVALID_PARAMETER);
    CHECK(net == NULL);

    // Server list whose count claims 2 entries straddling into NOACCESS fails cleanly.
    BYTE *edge_srv = straddle + Z_PAGE_STRIDE - 8u;
    DWORD bad_cnt = 2u;
    DWORD dummy_ip = make_ip4(10, 0, 0, 1);
    memcpy(edge_srv, &bad_cnt, 4u);
    memcpy(edge_srv + 4u, &dummy_ip, 4u);
    net = (void *)(uintptr_t)0x1234u;
    CHECK(pDnsFindAuthoritativeZone("host.corp.zone137.test", 0u, edge_srv, &net) == ERROR_INVALID_PARAMETER);
    CHECK(net == NULL);

    // Unseeded zone fails with DNS_ERROR_RCODE_SERVER_FAILURE.
    CHECK(pDnsFindAuthoritativeZone("host.corp.zone137.test", 0u, NULL, &net) == Z_DNS_ERR_SERVER_FAILURE);
    CHECK(net == NULL);

    HANDLE ctx = NULL;
    CHECK(pDnsAcquireContextHandle_A(0u, NULL, &ctx) == ERROR_SUCCESS && ctx != NULL);

    // NS + A without SOA must still fail (SOA is required).
    CHECK(seed_ns(pDnsModifyRecordsInSet_A, ctx, "corp.zone137.test", "ns1.corp.zone137.test"));
    CHECK(seed_ns(pDnsModifyRecordsInSet_A, ctx, "corp.zone137.test", "ns2.corp.zone137.test"));
    CHECK(seed_a(pDnsModifyRecordsInSet_A, ctx, "ns1.corp.zone137.test", make_ip4(10, 137, 1, 10)));
    CHECK(seed_a(pDnsModifyRecordsInSet_A, ctx, "ns2.corp.zone137.test", make_ip4(10, 137, 1, 20)));
    CHECK(pDnsFindAuthoritativeZone("host.corp.zone137.test", 0u, NULL, &net) == Z_DNS_ERR_SERVER_FAILURE);
    CHECK(net == NULL);

    // SOA without any resolvable A record fails.
    CHECK(seed_soa(pDnsModifyRecordsInSet_A, ctx, "orphan.zone137.test", "missing.orphan.zone137.test", "admin.orphan.zone137.test"));
    CHECK(pDnsFindAuthoritativeZone("host.orphan.zone137.test", 0u, NULL, &net) == Z_DNS_ERR_SERVER_FAILURE);
    CHECK(net == NULL);

    // Single-label and root reverse zones rejected per Faz_ValidateZoneNameForUpdate.
    CHECK(seed_soa(pDnsModifyRecordsInSet_A, ctx, "singlelabel", "ns1.corp.zone137.test", "admin.singlelabel"));
    CHECK(pDnsFindAuthoritativeZone("singlelabel", 0u, NULL, &net) == Z_DNS_ERR_SERVER_FAILURE);
    CHECK(seed_soa(pDnsModifyRecordsInSet_A, ctx, "in-addr.arpa", "ns1.corp.zone137.test", "admin.in-addr.arpa"));
    CHECK(pDnsFindAuthoritativeZone("1.137.10.in-addr.arpa", 0u, NULL, &net) == Z_DNS_ERR_SERVER_FAILURE);

    // Multi-label reverse zone succeeds when backed by local SOA + A.
    CHECK(seed_soa(pDnsModifyRecordsInSet_A, ctx, "137.10.in-addr.arpa", "ns1.corp.zone137.test", "admin.137.10.in-addr.arpa"));
    CHECK(pDnsFindAuthoritativeZone("5.1.137.10.in-addr.arpa", 0u, NULL, &net) == ERROR_SUCCESS);
    CHECK(net != NULL);
    {
        uintptr_t search = rd_ptr(net, offsetof(z_xp_netinfo_hdr_64, pSearchList));
        CHECK(search != 0u);
        const char *zname = (const char *)rd_ptr((const void *)search, 0u);
        CHECK(zname != NULL && strcmp(zname, "137.10.in-addr.arpa") == 0);
    }
    pDnsFree(net, Z_DNS_FREE_XP_NETINFO);

    // Seed real SOA for corp.zone137.test and verify unaligned inputs/outputs + full XP_NETINFO graph.
    CHECK(seed_soa(pDnsModifyRecordsInSet_A, ctx, "corp.zone137.test", "ns1.corp.zone137.test", "hostmaster.corp.zone137.test"));

    BYTE odd_name_buf[64];
    odd_name_buf[0] = 0x5Au;
    memcpy(odd_name_buf + 1u, "App.Dept.CORP.zone137.test.", 28u);

    BYTE odd_srv_buf[16];
    DWORD valid_cnt = 1u;
    DWORD srv_hint = make_ip4(10, 137, 0, 1);
    memcpy(odd_srv_buf + 1u, &valid_cnt, 4u);
    memcpy(odd_srv_buf + 5u, &srv_hint, 4u);
    CHECK(pDnsFindAuthoritativeZone((LPCSTR)(odd_name_buf + 1u), 0u,
                                    odd_srv_buf + 1u, &net) == Z_DNS_ERR_SERVER_FAILURE);
    CHECK(net == NULL);
    srv_hint = make_ip4(10, 137, 1, 10);
    memcpy(odd_srv_buf + 5u, &srv_hint, 4u);

    BYTE odd_out_buf[16];
    memset(odd_out_buf, 0xCC, sizeof(odd_out_buf));
    CHECK(pDnsFindAuthoritativeZone(
        (LPCSTR)(odd_name_buf + 1u),
        0u,
        odd_srv_buf + 1u,
        (void **)(void *)(odd_out_buf + 1u)) == ERROR_SUCCESS);
    net = (void *)rd_ptr(odd_out_buf, 1u);
    CHECK(net != NULL);

    CHECK(rd_u32(net, offsetof(z_xp_netinfo_hdr_64, cAdapterCount)) == 1u);
    uintptr_t search_va = rd_ptr(net, offsetof(z_xp_netinfo_hdr_64, pSearchList));
    uintptr_t adapter_va = rd_ptr(net, sizeof(z_xp_netinfo_hdr_64));
    CHECK(search_va != 0u && adapter_va != 0u);
    const char *zone_str = (const char *)rd_ptr((const void *)search_va, 0u);
    CHECK(zone_str != NULL && strcmp(zone_str, "corp.zone137.test") == 0);
    CHECK(rd_ptr((const void *)adapter_va, offsetof(z_xp_adapter_hdr_64, pszAdapterGuidName)) == 0u);
    const char *primary_str = (const char *)rd_ptr((const void *)adapter_va, offsetof(z_xp_adapter_hdr_64, pszAdapterDomain));
    CHECK(primary_str != NULL && strcmp(primary_str, "ns1.corp.zone137.test") == 0);
    CHECK(rd_u32((const void *)adapter_va, offsetof(z_xp_adapter_hdr_64, cServerCount)) == 2u);
    CHECK(rd_u32((const void *)adapter_va, sizeof(z_xp_adapter_hdr_64) + offsetof(z_xp_server_info_64, ipAddress)) == make_ip4(10, 137, 1, 10));
    CHECK(rd_u32((const void *)adapter_va, sizeof(z_xp_adapter_hdr_64) + sizeof(z_xp_server_info_64) + offsetof(z_xp_server_info_64, ipAddress)) == make_ip4(10, 137, 1, 20));

    // Free via 0x20001 + verify double-free and bogus-pointer calls are safe no-ops.
    pDnsFree(net, Z_DNS_FREE_XP_NETINFO);
    pDnsFree(net, Z_DNS_FREE_XP_NETINFO);
    pDnsFree((void *)(uintptr_t)0x1000u, Z_DNS_FREE_XP_NETINFO);

    // Subzone SOA shadows parent SOA for descendants; flat free also works cleanly.
    CHECK(seed_a(pDnsModifyRecordsInSet_A, ctx, "ns-sub.sub.corp.zone137.test", make_ip4(10, 137, 2, 50)));
    CHECK(seed_soa(pDnsModifyRecordsInSet_A, ctx, "sub.corp.zone137.test", "ns-sub.sub.corp.zone137.test", "admin.sub.corp.zone137.test"));
    void *sub_net = NULL;
    CHECK(pDnsFindAuthoritativeZone("leaf.sub.corp.zone137.test", 0u, NULL, &sub_net) == ERROR_SUCCESS);
    CHECK(sub_net != NULL);
    {
        uintptr_t s = rd_ptr(sub_net, offsetof(z_xp_netinfo_hdr_64, pSearchList));
        uintptr_t a = rd_ptr(sub_net, sizeof(z_xp_netinfo_hdr_64));
        CHECK(strcmp((const char *)rd_ptr((const void *)s, 0u), "sub.corp.zone137.test") == 0);
        CHECK(rd_u32((const void *)a, offsetof(z_xp_adapter_hdr_64, cServerCount)) == 1u);
        CHECK(rd_u32((const void *)a, sizeof(z_xp_adapter_hdr_64) + offsetof(z_xp_server_info_64, ipAddress)) == make_ip4(10, 137, 2, 50));
    }
    pDnsFree(sub_net, Z_DNS_FREE_FLAT);

    // =========================================================================
    // 2. DnsNotifyResolver: cache flush + guest SCM PARAMCHANGE + reentry
    // =========================================================================
    void *qrec = NULL;
    CHECK(pDnsQuery_A("ns1.corp.zone137.test", Z_DNS_TYPE_A, Z_DNS_QUERY_NO_WIRE, NULL, &qrec, NULL) == ERROR_SUCCESS);
    CHECK(qrec != NULL);
    pDnsRecordListFree(qrec, Z_DNS_FREE_RECORD_LIST);

    void *cache_tbl = NULL;
    CHECK(pDnsGetCacheDataTable(&cache_tbl) && cache_tbl != NULL);
    pDnsFree(cache_tbl, Z_DNS_FREE_FLAT);

    SetLastError(0x1337u);
    pDnsNotifyResolver(0u, NULL);
    CHECK(GetLastError() == 0x1337u);

    cache_tbl = (void *)(uintptr_t)0x9999u;
    CHECK(!pDnsGetCacheDataTable(&cache_tbl) && cache_tbl == NULL);

    HANDLE scm = pOpenSCManagerW(NULL, NULL, Z_SC_MANAGER_ALL_ACCESS);
    CHECK(scm != NULL);
    HANDLE h_dnscache = pCreateServiceW(
        scm, L"dnscache", L"dnscache", Z_SERVICE_ALL_ACCESS,
        Z_SERVICE_WIN32_OWN_PROCESS, Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL,
        L"C:\\Guest\\dnscache.exe", NULL, NULL, NULL, NULL, NULL);
    HANDLE h_dns_svc = pCreateServiceW(
        scm, L"dns", L"dns", Z_SERVICE_ALL_ACCESS,
        Z_SERVICE_WIN32_OWN_PROCESS, Z_SERVICE_DEMAND_START, Z_SERVICE_ERROR_NORMAL,
        L"C:\\Guest\\dns.exe", NULL, NULL, NULL, NULL, NULL);
    CHECK(h_dnscache != NULL && h_dns_svc != NULL);

    HANDLE sh_cache = pRegisterServiceCtrlHandlerExW(L"dnscache", (void *)guest_dnscache_handler, NULL);
    HANDLE sh_dns = pRegisterServiceCtrlHandlerExW(L"dns", (void *)guest_dns_server_handler, NULL);
    CHECK(sh_cache != NULL && sh_dns != NULL);

    Z_SERVICE_STATUS running;
    memset(&running, 0, sizeof(running));
    running.dwServiceType = Z_SERVICE_WIN32_OWN_PROCESS;
    running.dwCurrentState = Z_SERVICE_RUNNING;
    running.dwControlsAccepted = Z_SERVICE_ACCEPT_STOP;
    CHECK(pSetServiceStatus(sh_cache, &running));
    CHECK(pSetServiceStatus(sh_dns, &running));

    g_dnscache_hits = 0u;
    g_dnscache_ctrl = 0u;
    g_dnscache_reenter = 1u;
    g_dnscache_inner_faz = -1;
    g_dns_svc_hits = 0u;
    g_dns_svc_ctrl = 0u;

    pDnsNotifyResolver(1u, NULL);
    CHECK(g_dnscache_hits >= 1u && g_dnscache_ctrl == Z_SERVICE_CONTROL_PARAMCHANGE);
    CHECK(g_dnscache_inner_faz == ERROR_SUCCESS);
    CHECK(g_dns_svc_hits == 0u);

    // Create volatile guest HKLM\System\CurrentControlSet\Services\DNS key -> both signaled.
    HKEY h_dns_key = NULL;
    DWORD disp = 0u;
    CHECK(pRegCreateKeyExW(
        Z_HKEY_LOCAL_MACHINE,
        L"System\\CurrentControlSet\\Services\\DNS",
        0u, NULL, Z_REG_OPTION_VOLATILE, Z_KEY_WRITE, NULL, &h_dns_key, &disp) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_dns_key) == ERROR_SUCCESS);

    DWORD prev_cache_hits = g_dnscache_hits;
    pDnsNotifyResolver(0u, NULL);
    CHECK(g_dnscache_hits == prev_cache_hits + 1u);
    CHECK(g_dns_svc_hits == 1u && g_dns_svc_ctrl == Z_SERVICE_CONTROL_PARAMCHANGE);

    CHECK(pRegDeleteKeyW(Z_HKEY_LOCAL_MACHINE, L"System\\CurrentControlSet\\Services\\DNS") == ERROR_SUCCESS);
    CHECK(pDeleteService(h_dnscache));
    CHECK(pDeleteService(h_dns_svc));
    CHECK(pCloseServiceHandle(h_dnscache));
    CHECK(pCloseServiceHandle(h_dns_svc));
    CHECK(pCloseServiceHandle(scm));

    // =========================================================================
    // 3. DnsApiHeapReset: custom callbacks, reentry, odd-alignment, guards
    // =========================================================================
    // Reject non-executable callback pointers without crashing or mutating state.
    pDnsApiHeapReset((Z_DNS_ALLOC_FN)(void *)noaccess_page, NULL, NULL);
    pDnsApiHeapReset((Z_DNS_ALLOC_FN)(void *)ro_page, NULL, NULL);
    pDnsApiHeapReset(guest_dns_alloc, NULL, (Z_DNS_FREE_FN)(void *)ro_page);

    g_alloc_hits = 0u;
    g_free_hits = 0u;
    g_arena_pos = 0u;
    net = NULL;
    CHECK(pDnsFindAuthoritativeZone("default.corp.zone137.test", 0u, NULL, &net) == ERROR_SUCCESS);
    CHECK(net != NULL && g_alloc_hits == 0u && !ptr_in_arena(net));
    pDnsFree(net, Z_DNS_FREE_XP_NETINFO);

    // Install custom guest callbacks with odd-aligned arena return + callback reentry.
    pDnsApiHeapReset(guest_dns_alloc, guest_dns_realloc, guest_dns_free);
    g_odd_alloc = 1u;
    g_alloc_reenter = 1u;
    g_alloc_inner_rc = -1;

    void *custom_net = NULL;
    CHECK(pDnsFindAuthoritativeZone("custom.corp.zone137.test", 0u, NULL, &custom_net) == ERROR_SUCCESS);
    CHECK(custom_net != NULL && ptr_in_arena(custom_net));
    CHECK(((uintptr_t)custom_net & 1u) != 0u);
    CHECK(g_alloc_inner_rc == ERROR_SUCCESS);
    CHECK(g_alloc_hits == 2u && g_free_hits == 1u);
    {
        uintptr_t s = rd_ptr(custom_net, offsetof(z_xp_netinfo_hdr_64, pSearchList));
        CHECK(strcmp((const char *)rd_ptr((const void *)s, 0u), "corp.zone137.test") == 0);
    }

    // DnsAllocateRecord + DnsFree route through custom callbacks once dnsapi.rs heap hooks are wired.
    g_odd_alloc = 0u;
    DWORD alloc_before = g_alloc_hits;
    DWORD free_before = g_free_hits;
    void *custom_rec = pDnsAllocateRecord(16u);
    CHECK(custom_rec != NULL && ptr_in_arena(custom_rec));
    CHECK(g_alloc_hits == alloc_before + 1u);
    pDnsFree(custom_rec, Z_DNS_FREE_FLAT);
    CHECK(g_free_hits == free_before + 1u && g_last_freed == (uintptr_t)custom_rec);

    // Reset callbacks to default BEFORE freeing custom_net: recorded guest_dns_free still runs safely.
    pDnsApiHeapReset(NULL, NULL, NULL);
    free_before = g_free_hits;
    pDnsFree(custom_net, Z_DNS_FREE_XP_NETINFO);
    CHECK(g_free_hits == free_before + 1u && g_last_freed == (uintptr_t)custom_net);

    // Subsequent allocation uses default heap again.
    alloc_before = g_alloc_hits;
    net = NULL;
    CHECK(pDnsFindAuthoritativeZone("afterreset.corp.zone137.test", 0u, NULL, &net) == ERROR_SUCCESS);
    CHECK(net != NULL && !ptr_in_arena(net) && g_alloc_hits == alloc_before);
    pDnsFree(net, Z_DNS_FREE_XP_NETINFO);

    // OOM custom allocator -> ERROR_OUTOFMEMORY and NULL output.
    pDnsApiHeapReset(guest_oom_alloc, NULL, NULL);
    net = (void *)(uintptr_t)0x5555u;
    CHECK(pDnsFindAuthoritativeZone("oom.corp.zone137.test", 0u, NULL, &net) == ERROR_OUTOFMEMORY);
    CHECK(net == NULL);

    // Rogue custom allocator returning PAGE_NOACCESS -> caught safely without fault.
    g_rogue_ptr = (uintptr_t)noaccess_page;
    pDnsApiHeapReset(guest_rogue_alloc, NULL, NULL);
    net = (void *)(uintptr_t)0x6666u;
    CHECK(pDnsFindAuthoritativeZone("rogue.corp.zone137.test", 0u, NULL, &net) == ERROR_OUTOFMEMORY);
    CHECK(net == NULL);

    // Clean teardown.
    pDnsApiHeapReset(NULL, NULL, NULL);
    pDnsReleaseContextHandle(ctx);
    CHECK(pDnsRemoveRegistrations() == ERROR_SUCCESS);
    pDnsFlushResolverCache();

    CHECK(VirtualFree(straddle, 0, MEM_RELEASE));
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(noaccess_page, 0, MEM_RELEASE));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(dns));

    puts("PASS zero_zone137");
    return 0;
}
