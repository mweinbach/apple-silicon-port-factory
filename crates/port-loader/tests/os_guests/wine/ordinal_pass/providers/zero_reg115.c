// Dynamic Win64 guest test for legacy Windows 2000 dnsapi.dll exports:
// DnsAsyncRegisterInit, DnsAsyncRegisterTerm,
// DnsAsyncRegisterHostAddrs_A, DnsAsyncRegisterHostAddrs_UTF8, DnsAsyncRegisterHostAddrs_W,
// DnsDhcpSrvRegisterInit, DnsDhcpSrvRegisterTerm, DnsDhcpSrvRegisterHostName_W,
// DnsServiceNotificationRegister_A, DnsServiceNotificationRegister_UTF8, DnsServiceNotificationRegister_W,
// DnsServiceNotificationDeregister_A, DnsServiceNotificationDeregister_UTF8, DnsServiceNotificationDeregister_W.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

typedef union {
    DWORD ipAddr;
    uint64_t ip6Qword[2];
    BYTE ip6Byte[16];
} REG_HOST_ADDR_UNION;

typedef struct {
    REG_HOST_ADDR_UNION Addr;
    DWORD dwOptions;
} REG_HOST_ENTRY;

typedef struct {
    HANDLE hDoneEvent;
    DWORD dwStatus;
} REG_HOST_STATUS;

typedef char _assert_entry_size[sizeof(REG_HOST_ENTRY) == 24 ? 1 : -1];
typedef char _assert_entry_off[offsetof(REG_HOST_ENTRY, dwOptions) == 16 ? 1 : -1];
typedef char _assert_status_size[sizeof(REG_HOST_STATUS) == 16 ? 1 : -1];
typedef char _assert_status_off[offsetof(REG_HOST_STATUS, dwStatus) == 8 ? 1 : -1];

typedef DWORD (WINAPI *DnsAsyncRegisterInitFn)(LPCSTR);
typedef DWORD (WINAPI *DnsAsyncRegisterTermFn)(void);
typedef DWORD (WINAPI *DnsAsyncRegisterHostAddrsAFn)(
    LPCSTR, LPCSTR, const REG_HOST_ENTRY *, DWORD, const DWORD *, DWORD,
    LPCSTR, REG_HOST_STATUS *, DWORD, DWORD);
typedef DWORD (WINAPI *DnsAsyncRegisterHostAddrsWFn)(
    LPCWSTR, LPCWSTR, const REG_HOST_ENTRY *, DWORD, const DWORD *, DWORD,
    LPCWSTR, REG_HOST_STATUS *, DWORD, DWORD);

typedef DWORD (WINAPI *DnsDhcpSrvRegisterInitFn)(void);
typedef DWORD (WINAPI *DnsDhcpSrvRegisterTermFn)(void);
typedef void  (WINAPI *DhcpCallbackFn)(DWORD, void *);
// By-value REG_HOST_ENTRY exercises the Win64 hidden-pointer ABI directly.
typedef DWORD (WINAPI *DnsDhcpSrvRegisterHostNameWFn)(
    REG_HOST_ENTRY, LPCWSTR, DWORD, DWORD, DhcpCallbackFn, void *, const DWORD *, DWORD);

typedef LONG (WINAPI *DnsSvcNotifRegAFn)(LPCSTR, DWORD);
typedef LONG (WINAPI *DnsSvcNotifRegWFn)(LPCWSTR, DWORD);
typedef LONG (WINAPI *DnsSvcNotifDeregAFn)(LPCSTR);
typedef LONG (WINAPI *DnsSvcNotifDeregWFn)(LPCWSTR);

typedef void  (WINAPI *DnsVoidAdapterFn)(LPCWSTR);
typedef BOOL  (WINAPI *DnsSetMaxAddrFn)(LPCWSTR, DWORD);
typedef LONG  (WINAPI *DnsQueryAFn)(LPCSTR, WORD, DWORD, void *, void **, void **);
typedef LONG  (WINAPI *DnsQueryWFn)(LPCWSTR, WORD, DWORD, void *, void **, void **);
typedef void  (WINAPI *DnsRecordListFreeFn)(void *, DWORD);
typedef LONG  (WINAPI *DnsUpdateTestWFn)(HANDLE, LPCWSTR, DWORD, void *);
typedef LONG  (WINAPI *DnsRemoveRegistrationsFn)(void);

typedef LONG (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, HKEY *);
typedef LONG (WINAPI *RegQueryValueExWFn)(HKEY, LPCWSTR, DWORD *, DWORD *, BYTE *, DWORD *);
typedef LONG (WINAPI *RegDeleteKeyWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegCloseKeyFn)(HKEY);

typedef DWORD (WINAPI *ServiceCtrlExFn)(DWORD, DWORD, void *, void *);
typedef SERVICE_STATUS_HANDLE (WINAPI *RegisterSvcCtrlExWFn)(LPCWSTR, ServiceCtrlExFn, void *);
typedef BOOL (WINAPI *SetServiceStatusFn)(SERVICE_STATUS_HANDLE, SERVICE_STATUS *);

#define REGISTER_HOST_A_VAL             0x00000001u
#define REGISTER_HOST_PTR_VAL           0x00000002u
#define REGISTER_HOST_AAAA_VAL          0x00000008u

#define DYNDNS_REG_DEREGISTER_VAL       0x00000020u

#define DYNDNS_DELETE_ENTRY_VAL         0x00000001u
#define DYNDNS_ADD_ENTRY_VAL            0x00000002u
#define DYNDNS_REG_FWD_VAL              0x00000004u

#define ERR_SERVICE_DOES_NOT_EXIST_VAL  1060L
#define ERR_SERVICE_NOT_ACTIVE_VAL      1062u
#define ERR_INTERNAL_ERROR_VAL          1359u
#define ERR_INVALID_OPERATION_VAL       4317u

#define DNS_TYPE_A_VAL                  0x0001u
#define DNS_TYPE_PTR_VAL                0x000Cu
#define DNS_TYPE_AAAA_VAL               0x001Cu
#define DNS_QUERY_NO_WIRE_VAL           0x00000010u
#define DNS_FREE_RECORD_LIST_VAL        1u
#define DNS_ERR_YXDOMAIN_VAL            9006L
#define DNS_INFO_NO_RECORDS_VAL         9501L

static DWORD make_ipv4(unsigned a, unsigned b, unsigned c, unsigned d) {
    unsigned char raw[4] = { (unsigned char)a, (unsigned char)b, (unsigned char)c, (unsigned char)d };
    DWORD v = 0;
    memcpy(&v, raw, 4);
    return v;
}

static REG_HOST_ENTRY make_v4_entry(DWORD ip, DWORD opts) {
    REG_HOST_ENTRY e;
    memset(&e, 0, sizeof(e));
    e.Addr.ipAddr = ip;
    e.dwOptions = opts;
    return e;
}

static REG_HOST_ENTRY make_v6_entry(const unsigned char ip6[16], DWORD opts) {
    REG_HOST_ENTRY e;
    memset(&e, 0, sizeof(e));
    memcpy(e.Addr.ip6Byte, ip6, 16);
    e.dwOptions = opts;
    return e;
}

static DWORD rd_u32(const void *p, size_t off) {
    DWORD v = 0;
    memcpy(&v, (const unsigned char *)p + off, 4);
    return v;
}

static const void *rd_ptr(const void *p, size_t off) {
    const void *v = NULL;
    memcpy(&v, (const unsigned char *)p + off, sizeof(v));
    return v;
}

static int read_reg_dword(
    RegOpenKeyExWFn pOpen,
    RegQueryValueExWFn pQuery,
    RegCloseKeyFn pClose,
    LPCWSTR subkey,
    LPCWSTR name,
    DWORD *out_val
) {
    HKEY hk = NULL;
    if (pOpen(HKEY_LOCAL_MACHINE, subkey, 0, KEY_READ, &hk) != ERROR_SUCCESS || hk == NULL) {
        return 0;
    }
    DWORD ty = 0;
    DWORD cb = sizeof(DWORD);
    DWORD val = 0;
    LONG rc = pQuery(hk, name, NULL, &ty, (BYTE *)&val, &cb);
    (void)pClose(hk);
    if (rc == ERROR_SUCCESS && ty == REG_DWORD && cb == sizeof(DWORD)) {
        *out_val = val;
        return 1;
    }
    return 0;
}

/* Reentrant DHCP callback state */
static DnsDhcpSrvRegisterHostNameWFn g_dhcp_reg_host = NULL;
static DnsDhcpSrvRegisterTermFn g_dhcp_term = NULL;
static volatile LONG g_dhcp_cb_hits = 0;
static volatile DWORD g_dhcp_cb_last_status = 0xDEADu;
static void *volatile g_dhcp_cb_last_ctx = NULL;
static volatile DWORD g_dhcp_nested_rc = 0xDEADu;

static void WINAPI dhcp_reentrant_cb(DWORD status, void *ctx) {
    LONG hit = ++g_dhcp_cb_hits;
    g_dhcp_cb_last_status = status;
    g_dhcp_cb_last_ctx = ctx;
    if (hit == 1 && g_dhcp_reg_host != NULL) {
        REG_HOST_ENTRY nested = make_v4_entry(
            make_ipv4(198, 51, 100, 62),
            REGISTER_HOST_A_VAL | REGISTER_HOST_PTR_VAL
        );
        g_dhcp_nested_rc = g_dhcp_reg_host(
            nested,
            L"nested-guest115.reg115.local",
            180u,
            DYNDNS_ADD_ENTRY_VAL | DYNDNS_REG_FWD_VAL,
            dhcp_reentrant_cb,
            (void *)(uintptr_t)0x2222u,
            NULL,
            0u
        );
    }
}

static void WINAPI dhcp_term_cb(DWORD status, void *ctx) {
    (void)ctx;
    g_dhcp_cb_last_status = status;
    if (g_dhcp_term != NULL) {
        (void)g_dhcp_term();
    }
}

/* Reentrant service-notification handler state */
static DnsSvcNotifDeregWFn g_svc_dereg_w = NULL;
static DnsQueryWFn g_dns_query_w = NULL;
static DnsRecordListFreeFn g_dns_free_list = NULL;
static volatile LONG g_svc_hits = 0;
static volatile DWORD g_svc_last_ctrl = 0;
static volatile uintptr_t g_svc_last_ctx = 0;
static volatile int g_svc_saw_fresh_record = 0;

static DWORD WINAPI guest_svc_ctrl_ex(DWORD control, DWORD event_type, void *event_data, void *ctx) {
    (void)event_type;
    (void)event_data;
    g_svc_hits++;
    g_svc_last_ctrl = control;
    g_svc_last_ctx = (uintptr_t)ctx;
    if (g_dns_query_w != NULL && g_dns_free_list != NULL) {
        void *rec = NULL;
        if (g_dns_query_w(L"svcnode115.reg115.local", DNS_TYPE_A_VAL, DNS_QUERY_NO_WIRE_VAL,
                          NULL, &rec, NULL) == ERROR_SUCCESS && rec != NULL) {
            g_svc_saw_fresh_record = 1;
            g_dns_free_list(rec, DNS_FREE_RECORD_LIST_VAL);
        }
    }
    if ((uintptr_t)ctx == 0x55u && g_svc_dereg_w != NULL) {
        (void)g_svc_dereg_w(L"ZeroReg115Svc");
    }
    return ERROR_SUCCESS;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dns = LoadLibraryW(L"dnsapi.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && dns != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(dns) && is_port_builtin(adv));

    DnsAsyncRegisterInitFn pAsyncInit =
        (DnsAsyncRegisterInitFn)(void *)GetProcAddress(dns, "DnsAsyncRegisterInit");
    DnsAsyncRegisterTermFn pAsyncTerm =
        (DnsAsyncRegisterTermFn)(void *)GetProcAddress(dns, "DnsAsyncRegisterTerm");
    DnsAsyncRegisterHostAddrsAFn pAsyncAddrsA =
        (DnsAsyncRegisterHostAddrsAFn)(void *)GetProcAddress(dns, "DnsAsyncRegisterHostAddrs_A");
    DnsAsyncRegisterHostAddrsAFn pAsyncAddrsU8 =
        (DnsAsyncRegisterHostAddrsAFn)(void *)GetProcAddress(dns, "DnsAsyncRegisterHostAddrs_UTF8");
    DnsAsyncRegisterHostAddrsWFn pAsyncAddrsW =
        (DnsAsyncRegisterHostAddrsWFn)(void *)GetProcAddress(dns, "DnsAsyncRegisterHostAddrs_W");

    DnsDhcpSrvRegisterInitFn pDhcpInit =
        (DnsDhcpSrvRegisterInitFn)(void *)GetProcAddress(dns, "DnsDhcpSrvRegisterInit");
    DnsDhcpSrvRegisterTermFn pDhcpTerm =
        (DnsDhcpSrvRegisterTermFn)(void *)GetProcAddress(dns, "DnsDhcpSrvRegisterTerm");
    DnsDhcpSrvRegisterHostNameWFn pDhcpHostW =
        (DnsDhcpSrvRegisterHostNameWFn)(void *)GetProcAddress(dns, "DnsDhcpSrvRegisterHostName_W");

    DnsSvcNotifRegAFn pSvcRegA =
        (DnsSvcNotifRegAFn)(void *)GetProcAddress(dns, "DnsServiceNotificationRegister_A");
    DnsSvcNotifRegAFn pSvcRegU8 =
        (DnsSvcNotifRegAFn)(void *)GetProcAddress(dns, "DnsServiceNotificationRegister_UTF8");
    DnsSvcNotifRegWFn pSvcRegW =
        (DnsSvcNotifRegWFn)(void *)GetProcAddress(dns, "DnsServiceNotificationRegister_W");
    DnsSvcNotifDeregAFn pSvcDeregA =
        (DnsSvcNotifDeregAFn)(void *)GetProcAddress(dns, "DnsServiceNotificationDeregister_A");
    DnsSvcNotifDeregAFn pSvcDeregU8 =
        (DnsSvcNotifDeregAFn)(void *)GetProcAddress(dns, "DnsServiceNotificationDeregister_UTF8");
    DnsSvcNotifDeregWFn pSvcDeregW =
        (DnsSvcNotifDeregWFn)(void *)GetProcAddress(dns, "DnsServiceNotificationDeregister_W");

    DnsVoidAdapterFn pEnableDyn =
        (DnsVoidAdapterFn)(void *)GetProcAddress(dns, "DnsEnableDynamicRegistration");
    DnsVoidAdapterFn pDisableDyn =
        (DnsVoidAdapterFn)(void *)GetProcAddress(dns, "DnsDisableDynamicRegistration");
    DnsVoidAdapterFn pEnableDom =
        (DnsVoidAdapterFn)(void *)GetProcAddress(dns, "DnsEnableAdapterDomainNameRegistration");
    DnsVoidAdapterFn pDisableDom =
        (DnsVoidAdapterFn)(void *)GetProcAddress(dns, "DnsDisableAdapterDomainNameRegistration");
    DnsSetMaxAddrFn pSetMaxAddr =
        (DnsSetMaxAddrFn)(void *)GetProcAddress(dns, "DnsSetMaxNumberOfAddressesToRegister");
    DnsQueryAFn pQueryA = (DnsQueryAFn)(void *)GetProcAddress(dns, "DnsQuery_A");
    DnsQueryAFn pQueryU8 = (DnsQueryAFn)(void *)GetProcAddress(dns, "DnsQuery_UTF8");
    DnsQueryWFn pQueryW = (DnsQueryWFn)(void *)GetProcAddress(dns, "DnsQuery_W");
    DnsRecordListFreeFn pFreeList =
        (DnsRecordListFreeFn)(void *)GetProcAddress(dns, "DnsRecordListFree");
    DnsUpdateTestWFn pUpdateTestW =
        (DnsUpdateTestWFn)(void *)GetProcAddress(dns, "DnsUpdateTest_W");
    DnsRemoveRegistrationsFn pRemoveRegs =
        (DnsRemoveRegistrationsFn)(void *)GetProcAddress(dns, "DnsRemoveRegistrations");

    RegOpenKeyExWFn pRegOpen = (RegOpenKeyExWFn)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    RegQueryValueExWFn pRegQuery =
        (RegQueryValueExWFn)(void *)GetProcAddress(adv, "RegQueryValueExW");
    RegDeleteKeyWFn pRegDelKey = (RegDeleteKeyWFn)(void *)GetProcAddress(adv, "RegDeleteKeyW");
    RegCloseKeyFn pRegClose = (RegCloseKeyFn)(void *)GetProcAddress(adv, "RegCloseKey");
    RegisterSvcCtrlExWFn pRegSvcCtrlEx =
        (RegisterSvcCtrlExWFn)(void *)GetProcAddress(adv, "RegisterServiceCtrlHandlerExW");
    SetServiceStatusFn pSetSvcStatus =
        (SetServiceStatusFn)(void *)GetProcAddress(adv, "SetServiceStatus");

    CHECK(pAsyncInit && pAsyncTerm && pAsyncAddrsA && pAsyncAddrsU8 && pAsyncAddrsW);
    CHECK(pDhcpInit && pDhcpTerm && pDhcpHostW);
    CHECK(pSvcRegA && pSvcRegU8 && pSvcRegW && pSvcDeregA && pSvcDeregU8 && pSvcDeregW);
    CHECK(pEnableDyn && pDisableDyn && pEnableDom && pDisableDom && pSetMaxAddr);
    CHECK(pQueryA && pQueryU8 && pQueryW && pFreeList && pUpdateTestW && pRemoveRegs);
    CHECK(pRegOpen && pRegQuery && pRegDelKey && pRegClose && pRegSvcCtrlEx && pSetSvcStatus);

    g_dhcp_reg_host = pDhcpHostW;
    g_dhcp_term = pDhcpTerm;
    g_svc_dereg_w = pSvcDeregW;
    g_dns_query_w = pQueryW;
    g_dns_free_list = pFreeList;

    /* Direct exception probe before DnsRemoveRegistrations (frozen baseline
       hits Wine stub exception immediately without mutating DNS/registry). */
    const DWORD sentinel_err = 0x24681357u;
    SetLastError(sentinel_err);
    CHECK(pAsyncTerm() == ERR_INTERNAL_ERROR_VAL);
    CHECK(GetLastError() == sentinel_err);

    CHECK(pRemoveRegs() == ERROR_SUCCESS);
    pEnableDyn(NULL);

    /* ------------------------------------------------------------------ */
    /* 1. DnsAsyncRegister* lifecycle, policy, registry, and pending status */
    /* ------------------------------------------------------------------ */
    DWORD srv_ip = make_ipv4(198, 51, 100, 1);
    DWORD v4_ip1 = make_ipv4(198, 51, 100, 31);
    DWORD v4_ip2 = make_ipv4(198, 51, 100, 99);
    const unsigned char v6_raw[16] = {
        0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x31
    };
    REG_HOST_ENTRY uninit_e = make_v4_entry(v4_ip1, REGISTER_HOST_A_VAL | REGISTER_HOST_PTR_VAL);
    CHECK(pAsyncAddrsW(L"{REG115-GUEST-NIC}", L"host115", &uninit_e, 1u, &srv_ip, 1u,
                       L"reg115.local", NULL, 300u, 0u) == ERR_SERVICE_NOT_ACTIVE_VAL);

    /* Global DisableDynamicUpdate blocks DnsAsyncRegisterInit with 0x10dd. */
    pDisableDyn(NULL);
    CHECK(pAsyncInit(NULL) == ERR_INVALID_OPERATION_VAL);
    pEnableDyn(NULL);

    /* Invalid, arbitrary HKLM, and traversal root keys rejected. */
    CHECK(pAsyncInit((LPCSTR)(uintptr_t)1) == ERROR_INVALID_PARAMETER);
    CHECK(pAsyncInit("System\\..\\Evil") == ERROR_INVALID_PARAMETER);
    CHECK(pAsyncInit("Software\\ZeroReg115\\Adapters") == ERROR_INVALID_PARAMETER);
    CHECK(pAsyncInit("System\\CurrentControlSet\\Services") == ERROR_INVALID_PARAMETER);
    CHECK(pAsyncInit("System\\CurrentControlSet\\Services\\Tcpip\\Parameters")
          == ERROR_INVALID_PARAMETER);
    CHECK(pAsyncInit("System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdaptersEvil")
          == ERROR_INVALID_PARAMETER);
    CHECK(pAsyncInit("System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\..\\Interfaces")
          == ERROR_INVALID_PARAMETER);

    /* Odd-aligned custom root under dedicated DNSRegisteredAdapters succeeds;
       double Init fails with 1359. */
    unsigned char root_raw[128];
    memset(root_raw, 0xCC, sizeof(root_raw));
    const char *root_src =
        "System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\ZeroReg115";
    memcpy(root_raw + 1, root_src, strlen(root_src) + 1);
    CHECK(pAsyncInit((LPCSTR)(root_raw + 1)) == ERROR_SUCCESS);
    CHECK(root_raw[0] == 0xCC);
    CHECK(pAsyncInit(NULL) == ERR_INTERNAL_ERROR_VAL);

    /* Adapter names with separators or traversal rejected on register & deregister. */
    CHECK(pAsyncAddrsW(L"bad\\nic", L"host115", &uninit_e, 1u, &srv_ip, 1u,
                       L"reg115.local", NULL, 120u, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pAsyncAddrsW(L"bad/nic", L"host115", &uninit_e, 1u, &srv_ip, 1u,
                       L"reg115.local", NULL, 120u, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pAsyncAddrsW(L"..", L"host115", &uninit_e, 1u, &srv_ip, 1u,
                       L"reg115.local", NULL, 120u, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pAsyncAddrsA("..\\Interfaces", NULL, NULL, 0u, NULL, 0u,
                       NULL, NULL, 0u, DYNDNS_REG_DEREGISTER_VAL) == ERROR_INVALID_PARAMETER);
    CHECK(pAsyncAddrsU8("foo..bar", NULL, NULL, 0u, NULL, 0u,
                        NULL, NULL, 0u, DYNDNS_REG_DEREGISTER_VAL) == ERROR_INVALID_PARAMETER);

    /* Configure adapter policies via policy107 exports. */
    static const WCHAR kAdapterW[] = L"{REG115-GUEST-NIC}";
    pEnableDyn(kAdapterW);
    pEnableDom(kAdapterW);
    CHECK(pSetMaxAddr(kAdapterW, 2u) == TRUE);

    /* Pack 3 entries at an odd address (3rd entry must be clamped by max=2). */
    REG_HOST_ENTRY raw_entries[3];
    raw_entries[0] = make_v4_entry(v4_ip1, REGISTER_HOST_A_VAL | REGISTER_HOST_PTR_VAL);
    raw_entries[1] = make_v6_entry(v6_raw, REGISTER_HOST_AAAA_VAL);
    raw_entries[2] = make_v4_entry(v4_ip2, REGISTER_HOST_A_VAL);
    unsigned char unaligned_entries[1 + sizeof(raw_entries) + 1];
    unaligned_entries[0] = 0xAA;
    memcpy(unaligned_entries + 1, raw_entries, sizeof(raw_entries));
    unaligned_entries[1 + sizeof(raw_entries)] = 0xAA;

    unsigned char unaligned_srvs[1 + sizeof(DWORD) + 1];
    unaligned_srvs[0] = 0xBB;
    memcpy(unaligned_srvs + 1, &srv_ip, sizeof(DWORD));
    unaligned_srvs[1 + sizeof(DWORD)] = 0xBB;

    HANDLE hDone = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(hDone != NULL);
    REG_HOST_STATUS init_st;
    init_st.hDoneEvent = hDone;
    init_st.dwStatus = 0xCAFEBABEu;
    unsigned char unaligned_status[1 + sizeof(REG_HOST_STATUS) + 1];
    unaligned_status[0] = 0xDD;
    memcpy(unaligned_status + 1, &init_st, sizeof(REG_HOST_STATUS));
    unaligned_status[1 + sizeof(REG_HOST_STATUS)] = 0xDD;

    CHECK(pAsyncAddrsW(
        kAdapterW,
        L"host115",
        (const REG_HOST_ENTRY *)(unaligned_entries + 1),
        3u,
        (const DWORD *)(unaligned_srvs + 1),
        1u,
        L"reg115.local",
        (REG_HOST_STATUS *)(unaligned_status + 1),
        420u,
        0u
    ) == ERROR_SUCCESS);
    CHECK(unaligned_status[0] == 0xDD && unaligned_status[1 + sizeof(REG_HOST_STATUS)] == 0xDD);
    CHECK(WaitForSingleObject(hDone, 0) == WAIT_OBJECT_0);
    {
        REG_HOST_STATUS got_st;
        memcpy(&got_st, unaligned_status + 1, sizeof(got_st));
        CHECK(got_st.dwStatus == ERROR_SUCCESS);
    }

    /* Verify genuine integration with DnsUpdateTest_W and DnsQuery_{W,A,UTF8}. */
    CHECK(pUpdateTestW(NULL, L"host115.reg115.local", 0u, NULL) == DNS_ERR_YXDOMAIN_VAL);
    {
        void *rec = NULL;
        CHECK(pQueryW(L"host115.reg115.local", DNS_TYPE_A_VAL, DNS_QUERY_NO_WIRE_VAL,
                      NULL, &rec, NULL) == ERROR_SUCCESS);
        CHECK(rec != NULL);
        CHECK(rd_u32(rec, 32) == v4_ip1);
        CHECK(rd_ptr(rec, 0) == NULL); /* 3rd entry was clamped by max=2 */
        pFreeList(rec, DNS_FREE_RECORD_LIST_VAL);
    }
    {
        void *rec = NULL;
        CHECK(pQueryA("host115.reg115.local", DNS_TYPE_AAAA_VAL, DNS_QUERY_NO_WIRE_VAL,
                      NULL, &rec, NULL) == ERROR_SUCCESS);
        CHECK(rec != NULL);
        CHECK(memcmp((const unsigned char *)rec + 32, v6_raw, 16) == 0);
        pFreeList(rec, DNS_FREE_RECORD_LIST_VAL);
    }
    {
        void *rec = NULL;
        CHECK(pQueryU8("31.100.51.198.in-addr.arpa", DNS_TYPE_PTR_VAL, DNS_QUERY_NO_WIRE_VAL,
                       NULL, &rec, NULL) == ERROR_SUCCESS);
        CHECK(rec != NULL);
        const char *target = (const char *)rd_ptr(rec, 32);
        CHECK(target != NULL && strcmp(target, "host115.reg115.local") == 0);
        pFreeList(rec, DNS_FREE_RECORD_LIST_VAL);
    }

    /* Verify W2K registry snapshot written under constrained custom root key. */
    {
        static const WCHAR kRegAdapter[] =
            L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\ZeroReg115\\{REG115-GUEST-NIC}";
        DWORD v = 0;
        CHECK(read_reg_dword(pRegOpen, pRegQuery, pRegClose, kRegAdapter, L"RegisteredTTL", &v) && v == 420u);
        CHECK(read_reg_dword(pRegOpen, pRegQuery, pRegClose, kRegAdapter, L"RegisteredAddressCount", &v) && v == 2u);
        CHECK(read_reg_dword(pRegOpen, pRegQuery, pRegClose, kRegAdapter, L"RegisteredSinceBoot", &v) && v == 1u);
        CHECK(read_reg_dword(pRegOpen, pRegQuery, pRegClose, kRegAdapter, L"RegisteredFlags", &v) && v == 5u);
        CHECK(read_reg_dword(pRegOpen, pRegQuery, pRegClose, kRegAdapter, L"DNSServerAddressCount", &v) && v == 1u);
    }

    /* Deregister via _UTF8 clears local DNS records and deletes registry key. */
    CHECK(ResetEvent(hDone));
    CHECK(pAsyncAddrsU8(
        "{REG115-GUEST-NIC}", NULL, NULL, 0u, NULL, 0u, NULL,
        (REG_HOST_STATUS *)(unaligned_status + 1), 0u, DYNDNS_REG_DEREGISTER_VAL
    ) == ERROR_SUCCESS);
    CHECK(WaitForSingleObject(hDone, 0) == WAIT_OBJECT_0);
    {
        void *rec = NULL;
        CHECK(pQueryW(L"host115.reg115.local", DNS_TYPE_A_VAL, DNS_QUERY_NO_WIRE_VAL,
                      NULL, &rec, NULL) == DNS_INFO_NO_RECORDS_VAL);
        HKEY hk = NULL;
        CHECK(pRegOpen(HKEY_LOCAL_MACHINE,
                       L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\ZeroReg115\\{REG115-GUEST-NIC}",
                       0, KEY_READ, &hk) != ERROR_SUCCESS);
    }

    /* Zero DNS servers on non-remove returns ERROR_INVALID_PARAMETER and signals event. */
    CHECK(ResetEvent(hDone));
    CHECK(pAsyncAddrsA(
        "{REG115-GUEST-NIC}", "host115", &uninit_e, 1u, NULL, 0u,
        "reg115.local", (REG_HOST_STATUS *)(unaligned_status + 1), 100u, 0u
    ) == ERROR_INVALID_PARAMETER);
    CHECK(WaitForSingleObject(hDone, 0) == WAIT_OBJECT_0);

    /* Per-adapter DisableDynamicRegistration returns NO_ERROR and skips registration. */
    pDisableDyn(kAdapterW);
    CHECK(ResetEvent(hDone));
    CHECK(pAsyncAddrsA(
        "{REG115-GUEST-NIC}", "host115", &uninit_e, 1u, &srv_ip, 1u,
        "reg115.local", (REG_HOST_STATUS *)(unaligned_status + 1), 100u, 0u
    ) == ERROR_SUCCESS);
    CHECK(WaitForSingleObject(hDone, 0) == WAIT_OBJECT_0);
    {
        void *rec = NULL;
        CHECK(pQueryW(L"host115.reg115.local", DNS_TYPE_A_VAL, DNS_QUERY_NO_WIRE_VAL,
                      NULL, &rec, NULL) == DNS_INFO_NO_RECORDS_VAL);
    }
    pEnableDyn(kAdapterW);

    /* ------------------------------------------------------------------ */
    /* 2. DnsServiceNotification* + real advapi32 SCM handler + reentry   */
    /* ------------------------------------------------------------------ */
    CHECK(pSvcRegA(NULL, 6u) == ERROR_SUCCESS);
    CHECK(pSvcRegU8(NULL, 6u) == ERROR_SUCCESS);
    CHECK(pSvcRegW(NULL, 6u) == ERROR_SUCCESS);
    CHECK(pSvcDeregA(NULL) == ERROR_SUCCESS);
    CHECK(pSvcDeregU8(NULL) == ERROR_SUCCESS);
    CHECK(pSvcDeregW(NULL) == ERROR_SUCCESS);

    CHECK(pSvcRegW((LPCWSTR)(uintptr_t)1, 6u) == ERROR_INVALID_PARAMETER);
    CHECK(pSvcRegA("", 6u) == ERROR_INVALID_PARAMETER);
    CHECK(pSvcRegU8("ZeroReg115Svc", 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pSvcRegU8("ZeroReg115Svc", 256u) == ERROR_INVALID_PARAMETER);
    CHECK(pSvcRegW(L"NoSuchZeroReg115Svc", 6u) == ERR_SERVICE_DOES_NOT_EXIST_VAL);
    CHECK(pSvcRegA("NoSuchZeroReg115Svc", 6u) == ERR_SERVICE_DOES_NOT_EXIST_VAL);
    CHECK(pSvcDeregA((LPCSTR)(uintptr_t)1) == ERROR_INVALID_PARAMETER);

    SERVICE_STATUS_HANDLE hSvcStatus =
        pRegSvcCtrlEx(L"ZeroReg115Svc", guest_svc_ctrl_ex, (void *)(uintptr_t)0x55u);
    CHECK(hSvcStatus != NULL);
    {
        SERVICE_STATUS ss;
        memset(&ss, 0, sizeof(ss));
        ss.dwServiceType = SERVICE_WIN32_OWN_PROCESS;
        ss.dwCurrentState = SERVICE_RUNNING;
        ss.dwControlsAccepted = SERVICE_ACCEPT_STOP;
        CHECK(pSetSvcStatus(hSvcStatus, &ss));
    }

    /* Odd-aligned ANSI subscribe (code 6), then odd-aligned UTF-8 update (code 135). */
    unsigned char svc_a[32];
    svc_a[0] = 0xEE;
    memcpy(svc_a + 1, "ZeroReg115Svc", 14);
    CHECK(pSvcRegA((LPCSTR)(svc_a + 1), 6u) == ERROR_SUCCESS);
    unsigned char svc_u8[32];
    svc_u8[0] = 0xEE;
    memcpy(svc_u8 + 1, "zeroreg115svc", 14);
    CHECK(pSvcRegU8((LPCSTR)(svc_u8 + 1), 135u) == ERROR_SUCCESS);

    /* Trigger via DnsAsyncRegisterHostAddrs_W -> guest SCM handler fires with 135,
       observes freshly registered DNS record, and deregisters itself re-entrantly. */
    CHECK(pAsyncAddrsW(
        kAdapterW, L"svcnode115", &uninit_e, 1u, &srv_ip, 1u,
        L"reg115.local", NULL, 120u, 0u
    ) == ERROR_SUCCESS);
    CHECK(g_svc_hits == 1);
    CHECK(g_svc_last_ctrl == 135u);
    CHECK(g_svc_last_ctx == 0x55u);
    CHECK(g_svc_saw_fresh_record == 1);

    /* Second registration must NOT notify again because handler deregistered itself. */
    CHECK(pAsyncAddrsW(
        kAdapterW, L"svcnode115", &uninit_e, 1u, &srv_ip, 1u,
        L"reg115.local", NULL, 120u, 0u
    ) == ERROR_SUCCESS);
    CHECK(g_svc_hits == 1);

    /* Explicit _W register + _A/_UTF8 deregister. */
    CHECK(pSvcRegW(L"ZeroReg115Svc", 6u) == ERROR_SUCCESS);
    CHECK(pSvcDeregA((LPCSTR)(svc_a + 1)) == ERROR_SUCCESS);
    CHECK(pSvcDeregU8((LPCSTR)(svc_u8 + 1)) == ERROR_SUCCESS);

    CHECK(pAsyncTerm() == ERROR_SUCCESS);
    CHECK(pAsyncTerm() == ERR_INTERNAL_ERROR_VAL);

    /* ------------------------------------------------------------------ */
    /* 3. DnsDhcpSrvRegister* lifecycle, Win64 by-value ABI & reentry     */
    /* ------------------------------------------------------------------ */
    REG_HOST_ENTRY dhcp_e = make_v4_entry(
        make_ipv4(198, 51, 100, 61),
        REGISTER_HOST_A_VAL | REGISTER_HOST_PTR_VAL
    );
    CHECK(pDhcpHostW(dhcp_e, L"dhcp-guest115.reg115.local", 300u,
                     DYNDNS_ADD_ENTRY_VAL | DYNDNS_REG_FWD_VAL,
                     NULL, NULL, NULL, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pDhcpTerm() == ERROR_SUCCESS);

    CHECK(pDhcpInit() == ERROR_SUCCESS);
    CHECK(pDhcpInit() == ERROR_SUCCESS);

    /* Validation checks: missing PTR option, bad flags, bogus callback. */
    REG_HOST_ENTRY no_ptr = make_v4_entry(make_ipv4(198, 51, 100, 61), REGISTER_HOST_A_VAL);
    CHECK(pDhcpHostW(no_ptr, L"dhcp-guest115.reg115.local", 300u,
                     DYNDNS_ADD_ENTRY_VAL, NULL, NULL, NULL, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pDhcpHostW(dhcp_e, L"dhcp-guest115.reg115.local", 300u,
                     DYNDNS_ADD_ENTRY_VAL | DYNDNS_DELETE_ENTRY_VAL,
                     NULL, NULL, NULL, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pDhcpHostW(dhcp_e, NULL, 300u, DYNDNS_ADD_ENTRY_VAL,
                     NULL, NULL, NULL, 0u) == ERROR_INVALID_PARAMETER);
    CHECK(pDhcpHostW(dhcp_e, L"dhcp-guest115.reg115.local", 300u,
                     DYNDNS_ADD_ENTRY_VAL | DYNDNS_REG_FWD_VAL,
                     (DhcpCallbackFn)(uintptr_t)0x1234u, NULL, NULL, 0u)
          == ERROR_INVALID_PARAMETER);

    /* ADD with reentrant Win64 guest callback registers primary + nested host. */
    CHECK(pDhcpHostW(
        dhcp_e,
        L"dhcp-guest115.reg115.local",
        240u,
        DYNDNS_ADD_ENTRY_VAL | DYNDNS_REG_FWD_VAL,
        dhcp_reentrant_cb,
        (void *)(uintptr_t)0x1111u,
        (const DWORD *)(unaligned_srvs + 1),
        1u
    ) == ERROR_SUCCESS);
    CHECK(g_dhcp_nested_rc == ERROR_SUCCESS);
    CHECK(g_dhcp_cb_hits == 2);
    CHECK(g_dhcp_cb_last_status == 0u);
    CHECK(g_dhcp_cb_last_ctx == (void *)(uintptr_t)0x2222u);

    {
        void *rec = NULL;
        CHECK(pQueryW(L"dhcp-guest115.reg115.local", DNS_TYPE_A_VAL, DNS_QUERY_NO_WIRE_VAL,
                      NULL, &rec, NULL) == ERROR_SUCCESS);
        CHECK(rec != NULL && rd_u32(rec, 32) == make_ipv4(198, 51, 100, 61));
        pFreeList(rec, DNS_FREE_RECORD_LIST_VAL);

        rec = NULL;
        CHECK(pQueryW(L"nested-guest115.reg115.local", DNS_TYPE_A_VAL, DNS_QUERY_NO_WIRE_VAL,
                      NULL, &rec, NULL) == ERROR_SUCCESS);
        CHECK(rec != NULL && rd_u32(rec, 32) == make_ipv4(198, 51, 100, 62));
        pFreeList(rec, DNS_FREE_RECORD_LIST_VAL);
    }

    /* DELETE with NULL name resolves PTR -> removes forward A + PTR, then callback calls Term! */
    CHECK(pDhcpHostW(
        dhcp_e,
        NULL,
        0u,
        DYNDNS_DELETE_ENTRY_VAL | DYNDNS_REG_FWD_VAL,
        dhcp_term_cb,
        NULL,
        NULL,
        0u
    ) == ERROR_SUCCESS);
    CHECK(g_dhcp_cb_last_status == 0u);
    {
        void *rec = NULL;
        CHECK(pQueryW(L"dhcp-guest115.reg115.local", DNS_TYPE_A_VAL, DNS_QUERY_NO_WIRE_VAL,
                      NULL, &rec, NULL) == DNS_INFO_NO_RECORDS_VAL);
        rec = NULL;
        CHECK(pQueryU8("61.100.51.198.in-addr.arpa", DNS_TYPE_PTR_VAL, DNS_QUERY_NO_WIRE_VAL,
                       NULL, &rec, NULL) == DNS_INFO_NO_RECORDS_VAL);
    }
    /* Callback terminated DHCP registration -> subsequent call rejected. */
    CHECK(pDhcpHostW(dhcp_e, L"dhcp-guest115.reg115.local", 60u,
                     DYNDNS_ADD_ENTRY_VAL, NULL, NULL, NULL, 0u) == ERROR_INVALID_PARAMETER);

    /* Cleanup */
    CHECK(CloseHandle(hDone));
    pDisableDom(kAdapterW);
    (void)pRegDelKey(HKEY_LOCAL_MACHINE,
                     L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\Interfaces\\{REG115-GUEST-NIC}");
    (void)pRegDelKey(HKEY_LOCAL_MACHINE,
                     L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\ZeroReg115\\{REG115-GUEST-NIC}");
    (void)pRegDelKey(HKEY_LOCAL_MACHINE,
                     L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\DNSRegisteredAdapters\\ZeroReg115");
    CHECK(pRemoveRegs() == ERROR_SUCCESS);

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(dns));
    puts("PASS zero_reg115");
    return 0;
}
