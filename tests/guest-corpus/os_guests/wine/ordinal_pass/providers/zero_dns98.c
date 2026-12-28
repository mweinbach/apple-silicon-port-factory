// Dynamic Win64 guest test for Windows 2000 dnsapi.dll exports:
// DnsGetHostName_{A,UTF8,W}, DnsGetPrimaryDomainName_{UTF8,W},
// DnsGetNetworkInformation, DnsFreeNetworkInformation,
// DnsGetSearchInformation, DnsFreeSearchInformation,
// DnsFreeAdapterInformation, DnsGetIpAddressList, DnsGetDnsServerList.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>
#include <wchar.h>

typedef char  *(WINAPI *DnsGetHostNameUtf8Fn)(void);
typedef char  *(WINAPI *DnsGetHostNameAFn)(void);
typedef WCHAR *(WINAPI *DnsGetHostNameWFn)(void);
typedef char  *(WINAPI *DnsGetPrimaryDomainNameUtf8Fn)(void);
typedef WCHAR *(WINAPI *DnsGetPrimaryDomainNameWFn)(void);
typedef DWORD  (WINAPI *DnsGetIpAddressListFn)(void **);
typedef DWORD  (WINAPI *DnsGetDnsServerListFn)(void **);
typedef void  *(WINAPI *DnsGetNetworkInformationFn)(void);
typedef void   (WINAPI *DnsFreeNetworkInformationFn)(void *);
typedef void  *(WINAPI *DnsGetSearchInformationFn)(void);
typedef void   (WINAPI *DnsFreeSearchInformationFn)(void *);
typedef void   (WINAPI *DnsFreeAdapterInformationFn)(void *);
typedef void   (WINAPI *DnsFreeFn)(void *, DWORD);
typedef DWORD  (WINAPI *GetAdaptersInfoFn)(void *, ULONG *);

typedef LONG (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, HKEY *);
typedef LONG (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegCloseKeyFn)(HKEY);

#define DNS_FREE_FLAT_VAL            0u
#define ERR_BUFFER_OVERFLOW_VAL      111UL
#define ERR_NO_DATA_VAL              232UL
#define MAX_ADAPTER_COUNT            64u
#define MAX_ADDRS_PER_ADAPTER        64u
#define MAX_EXPECTED_IPS             256u
#define IP_ADAPTER_INFO_SIZE         704u
#define IP_ADAPTER_INFO_NAME_OFF     0x00Cu
#define IP_ADAPTER_INFO_ADDR_OFF     0x1B8u
#define IP_ADDR_STRING_SIZE          48u
#define IP_ADDR_STRING_IP_OFF        0x08u

#define DNS_FLAG_REG_ADAPTER_NAME    0x00000010u
#define DNS_FLAG_DYNAMIC_UPDATE      0x00000020u

typedef struct {
    uint32_t ip_address;
    uint32_t priority;
} dns_server_info_64;

typedef struct {
    char  *pszAdapterName;
    char  *pszDomain;
    void  *pIPAddresses;
    void  *pIPSubnetMasks;
    DWORD  dwInfoFlags;
    DWORD  cServerCount;
} dns_adapter_info_hdr_64;

typedef struct {
    char  *pszPrimaryDomainName;
    DWORD  cNameCount;
    DWORD  _pad;
} dns_search_info_hdr_64;

typedef struct {
    void  *pSearchInformation;
    DWORD  cAdapterCount;
    DWORD  _pad;
} dns_network_info_hdr_64;

static uint32_t make_ip_nbo(unsigned char a, unsigned char b, unsigned char c, unsigned char d) {
    unsigned char oct[4] = {a, b, c, d};
    uint32_t v = 0;
    memcpy(&v, oct, 4);
    return v;
}

static uintptr_t rd_uptr(const void *base, size_t off) {
    uintptr_t v = 0;
    memcpy(&v, (const unsigned char *)base + off, sizeof(v));
    return v;
}

static uint32_t rd_u32(const void *base, size_t off) {
    uint32_t v = 0;
    memcpy(&v, (const unsigned char *)base + off, sizeof(v));
    return v;
}

static int parse_ipv4_nbo(const char *s, size_t max_len, uint32_t *out) {
    unsigned char octets[4];
    size_t i = 0;
    for (int part = 0; part < 4; part++) {
        unsigned int val = 0;
        int digits = 0;
        while (i < max_len && s[i] >= '0' && s[i] <= '9') {
            val = val * 10u + (unsigned int)(s[i] - '0');
            if (val > 255u) {
                return 0;
            }
            digits++;
            i++;
        }
        if (digits == 0) {
            return 0;
        }
        octets[part] = (unsigned char)val;
        if (part < 3) {
            if (i >= max_len || s[i] != '.') {
                return 0;
            }
            i++;
        }
    }
    if (i < max_len && s[i] != '\0') {
        return 0;
    }
    memcpy(out, octets, 4);
    return 1;
}

static void set_reg_sz(
    RegCreateKeyExWFn pCreate,
    RegSetValueExWFn pSet,
    RegCloseKeyFn pClose,
    LPCWSTR subkey,
    LPCWSTR name,
    LPCWSTR value
) {
    HKEY hk = NULL;
    LONG rc = pCreate(HKEY_LOCAL_MACHINE, subkey, 0, NULL, 0, KEY_WRITE, NULL, &hk, NULL);
    if (rc == ERROR_SUCCESS && hk != NULL) {
        DWORD cb = (DWORD)((wcslen(value) + 1) * sizeof(WCHAR));
        (void)pSet(hk, name, 0, REG_SZ, (const BYTE *)value, cb);
        (void)pClose(hk);
    }
}

static void set_reg_dword(
    RegCreateKeyExWFn pCreate,
    RegSetValueExWFn pSet,
    RegCloseKeyFn pClose,
    LPCWSTR subkey,
    LPCWSTR name,
    DWORD value
) {
    HKEY hk = NULL;
    LONG rc = pCreate(HKEY_LOCAL_MACHINE, subkey, 0, NULL, 0, KEY_WRITE, NULL, &hk, NULL);
    if (rc == ERROR_SUCCESS && hk != NULL) {
        (void)pSet(hk, name, 0, REG_DWORD, (const BYTE *)&value, sizeof(value));
        (void)pClose(hk);
    }
}

static void del_reg_val(
    RegOpenKeyExWFn pOpen,
    RegDeleteValueWFn pDel,
    RegCloseKeyFn pClose,
    LPCWSTR subkey,
    LPCWSTR name
) {
    HKEY hk = NULL;
    if (pOpen(HKEY_LOCAL_MACHINE, subkey, 0, KEY_WRITE, &hk) == ERROR_SUCCESS && hk != NULL) {
        (void)pDel(hk, name);
        (void)pClose(hk);
    }
}

static int collect_local_adapters(
    GetAdaptersInfoFn pGetAdaptersInfo,
    uint32_t *out_ips,
    DWORD *out_ip_count,
    char *first_adapter_name,
    size_t first_adapter_cap
) {
    *out_ip_count = 0;
    first_adapter_name[0] = '\0';

    ULONG sz = 0;
    unsigned char *buf = NULL;
    DWORD rc = pGetAdaptersInfo(NULL, &sz);
    for (int attempt = 0; attempt < 4 && rc == ERR_BUFFER_OVERFLOW_VAL && sz > 0; attempt++) {
        if (buf != NULL) {
            HeapFree(GetProcessHeap(), 0, buf);
            buf = NULL;
        }
        buf = (unsigned char *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sz);
        CHECK(buf != NULL);
        rc = pGetAdaptersInfo(buf, &sz);
    }
    if (rc == ERR_NO_DATA_VAL) {
        if (buf != NULL) {
            HeapFree(GetProcessHeap(), 0, buf);
        }
        return 0;
    }
    CHECK(rc == ERROR_SUCCESS && buf != NULL);

    uint32_t per_adapter[MAX_ADAPTER_COUNT][MAX_ADDRS_PER_ADAPTER];
    DWORD per_count[MAX_ADAPTER_COUNT];
    DWORD adapter_total = 0;

    uintptr_t base = (uintptr_t)buf;
    uintptr_t end = base + (uintptr_t)sz;
    uintptr_t cur = base;

    while (cur != 0 && adapter_total < MAX_ADAPTER_COUNT) {
        CHECK(cur >= base && cur + IP_ADAPTER_INFO_SIZE <= end);
        if (first_adapter_name[0] == '\0') {
            const char *aname = (const char *)(cur + IP_ADAPTER_INFO_NAME_OFF);
            size_t len = 0;
            while (len + 1 < first_adapter_cap && len < 260 && aname[len] != '\0') {
                first_adapter_name[len] = aname[len];
                len++;
            }
            first_adapter_name[len] = '\0';
        }

        uintptr_t next_adapter = rd_uptr((const void *)cur, 0);
        uintptr_t addr_cur = cur + IP_ADAPTER_INFO_ADDR_OFF;
        DWORD n = 0;
        while (addr_cur != 0 && n < MAX_ADDRS_PER_ADAPTER) {
            CHECK(addr_cur >= base && addr_cur + IP_ADDR_STRING_SIZE <= end);
            uintptr_t next_addr = rd_uptr((const void *)addr_cur, 0);
            const char *ip_s = (const char *)(addr_cur + IP_ADDR_STRING_IP_OFF);
            uint32_t ip = 0;
            if (parse_ipv4_nbo(ip_s, 16, &ip) && ip != 0u && ip != 0xFFFFFFFFu) {
                per_adapter[adapter_total][n++] = ip;
            }
            addr_cur = next_addr;
        }
        if (n > 0) {
            for (DWORD lo = 0, hi = n - 1; lo < hi; lo++, hi--) {
                uint32_t tmp = per_adapter[adapter_total][lo];
                per_adapter[adapter_total][lo] = per_adapter[adapter_total][hi];
                per_adapter[adapter_total][hi] = tmp;
            }
            per_count[adapter_total] = n;
            adapter_total++;
        }
        cur = next_adapter;
    }

    HeapFree(GetProcessHeap(), 0, buf);

    DWORD count = 0;
    for (DWORD a = 0; a < adapter_total && count < MAX_EXPECTED_IPS; a++) {
        out_ips[count++] = per_adapter[a][0];
    }
    for (DWORD a = 0; a < adapter_total && count < MAX_EXPECTED_IPS; a++) {
        for (DWORD j = 1; j < per_count[a] && count < MAX_EXPECTED_IPS; j++) {
            out_ips[count++] = per_adapter[a][j];
        }
    }
    *out_ip_count = count;
    return 0;
}

int main(void) {
    static const WCHAR kTcpipParams[] =
        L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters";
    static const WCHAR kPolicyNt[] =
        L"Software\\Policies\\Microsoft\\Windows NT\\DNSClient";
    static const WCHAR kPolicySys[] =
        L"Software\\Policies\\Microsoft\\System\\DNSClient";

    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dns = LoadLibraryW(L"dnsapi.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE iph = LoadLibraryW(L"iphlpapi.dll");
    CHECK(k32 != NULL && dns != NULL && adv != NULL && iph != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(dns)
        && is_port_builtin(adv) && is_port_builtin(iph));

    DnsGetHostNameUtf8Fn pGetHostUtf8 =
        (DnsGetHostNameUtf8Fn)(void *)GetProcAddress(dns, "DnsGetHostName_UTF8");
    DnsGetHostNameAFn pGetHostA =
        (DnsGetHostNameAFn)(void *)GetProcAddress(dns, "DnsGetHostName_A");
    DnsGetHostNameWFn pGetHostW =
        (DnsGetHostNameWFn)(void *)GetProcAddress(dns, "DnsGetHostName_W");
    DnsGetPrimaryDomainNameUtf8Fn pGetPrimaryUtf8 =
        (DnsGetPrimaryDomainNameUtf8Fn)(void *)GetProcAddress(dns, "DnsGetPrimaryDomainName_UTF8");
    DnsGetPrimaryDomainNameWFn pGetPrimaryW =
        (DnsGetPrimaryDomainNameWFn)(void *)GetProcAddress(dns, "DnsGetPrimaryDomainName_W");
    DnsGetIpAddressListFn pGetIpList =
        (DnsGetIpAddressListFn)(void *)GetProcAddress(dns, "DnsGetIpAddressList");
    DnsGetDnsServerListFn pGetServerList =
        (DnsGetDnsServerListFn)(void *)GetProcAddress(dns, "DnsGetDnsServerList");
    DnsGetNetworkInformationFn pGetNetInfo =
        (DnsGetNetworkInformationFn)(void *)GetProcAddress(dns, "DnsGetNetworkInformation");
    DnsFreeNetworkInformationFn pFreeNetInfo =
        (DnsFreeNetworkInformationFn)(void *)GetProcAddress(dns, "DnsFreeNetworkInformation");
    DnsGetSearchInformationFn pGetSearchInfo =
        (DnsGetSearchInformationFn)(void *)GetProcAddress(dns, "DnsGetSearchInformation");
    DnsFreeSearchInformationFn pFreeSearchInfo =
        (DnsFreeSearchInformationFn)(void *)GetProcAddress(dns, "DnsFreeSearchInformation");
    DnsFreeAdapterInformationFn pFreeAdapterInfo =
        (DnsFreeAdapterInformationFn)(void *)GetProcAddress(dns, "DnsFreeAdapterInformation");
    DnsFreeFn pDnsFree =
        (DnsFreeFn)(void *)GetProcAddress(dns, "DnsFree");
    GetAdaptersInfoFn pGetAdaptersInfo =
        (GetAdaptersInfoFn)(void *)GetProcAddress(iph, "GetAdaptersInfo");

    RegCreateKeyExWFn pRegCreate =
        (RegCreateKeyExWFn)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    RegOpenKeyExWFn pRegOpen =
        (RegOpenKeyExWFn)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    RegSetValueExWFn pRegSet =
        (RegSetValueExWFn)(void *)GetProcAddress(adv, "RegSetValueExW");
    RegDeleteValueWFn pRegDel =
        (RegDeleteValueWFn)(void *)GetProcAddress(adv, "RegDeleteValueW");
    RegCloseKeyFn pRegClose =
        (RegCloseKeyFn)(void *)GetProcAddress(adv, "RegCloseKey");

    CHECK(pGetHostUtf8 && pGetHostA && pGetHostW);
    CHECK(pGetPrimaryUtf8 && pGetPrimaryW);
    CHECK(pGetIpList && pGetServerList);
    CHECK(pGetNetInfo && pFreeNetInfo && pGetSearchInfo && pFreeSearchInfo && pFreeAdapterInfo);
    CHECK(pDnsFree && pGetAdaptersInfo);
    CHECK(pRegCreate && pRegOpen && pRegSet && pRegDel && pRegClose);

    /* 1. DnsGetHostName_{UTF8,A,W}: default guest identity, registry override, empty value. */
    const DWORD sentinel_err = 0x24681357UL;
    del_reg_val(pRegOpen, pRegDel, pRegClose, kTcpipParams, L"Hostname");
    {
        SetLastError(sentinel_err);
        char *hu8 = pGetHostUtf8();
        char *ha = pGetHostA();
        WCHAR *hw = pGetHostW();
        CHECK(GetLastError() == sentinel_err);
        CHECK(hu8 != NULL && ha != NULL && hw != NULL);
        CHECK(hu8[0] != '\0' && strcmp(hu8, ha) == 0);
        CHECK(wcslen(hw) == strlen(hu8));
        pDnsFree(hu8, DNS_FREE_FLAT_VAL);
        pDnsFree(ha, DNS_FREE_FLAT_VAL);
        pDnsFree(hw, DNS_FREE_FLAT_VAL);
    }

    set_reg_sz(pRegCreate, pRegSet, pRegClose, kTcpipParams, L"Hostname", L"win2k-guest");
    {
        SetLastError(sentinel_err);
        char *hu8 = pGetHostUtf8();
        char *ha = pGetHostA();
        WCHAR *hw = pGetHostW();
        CHECK(GetLastError() == sentinel_err);
        CHECK(hu8 != NULL && strcmp(hu8, "win2k-guest") == 0);
        CHECK(ha != NULL && strcmp(ha, "win2k-guest") == 0);
        CHECK(hw != NULL && wcscmp(hw, L"win2k-guest") == 0);
        pDnsFree(hu8, DNS_FREE_FLAT_VAL);
        pDnsFree(ha, DNS_FREE_FLAT_VAL);
        pDnsFree(hw, DNS_FREE_FLAT_VAL);
    }

    set_reg_sz(pRegCreate, pRegSet, pRegClose, kTcpipParams, L"Hostname", L"");
    {
        char *hu8 = pGetHostUtf8();
        char *ha = pGetHostA();
        WCHAR *hw = pGetHostW();
        CHECK(hu8 != NULL && hu8[0] == '\0');
        CHECK(ha != NULL && ha[0] == '\0');
        CHECK(hw != NULL && hw[0] == 0);
        pDnsFree(hu8, DNS_FREE_FLAT_VAL);
        pDnsFree(ha, DNS_FREE_FLAT_VAL);
        pDnsFree(hw, DNS_FREE_FLAT_VAL);
    }
    del_reg_val(pRegOpen, pRegDel, pRegClose, kTcpipParams, L"Hostname");

    /* 2. DnsGetPrimaryDomainName_{UTF8,W}: absent -> NULL + ERROR_OUTOFMEMORY, precedence. */
    del_reg_val(pRegOpen, pRegDel, pRegClose, kPolicyNt, L"PrimaryDomainName");
    del_reg_val(pRegOpen, pRegDel, pRegClose, kPolicySys, L"PrimaryDNSSuffix");
    del_reg_val(pRegOpen, pRegDel, pRegClose, kTcpipParams, L"Domain");

    SetLastError(0);
    CHECK(pGetPrimaryUtf8() == NULL);
    CHECK(GetLastError() == ERROR_OUTOFMEMORY);
    SetLastError(0);
    CHECK(pGetPrimaryW() == NULL);
    CHECK(GetLastError() == ERROR_OUTOFMEMORY);

    set_reg_sz(pRegCreate, pRegSet, pRegClose, kTcpipParams, L"Domain", L"tcpip.example");
    {
        SetLastError(sentinel_err);
        char *du8 = pGetPrimaryUtf8();
        WCHAR *dw = pGetPrimaryW();
        CHECK(GetLastError() == sentinel_err);
        CHECK(du8 != NULL && strcmp(du8, "tcpip.example") == 0);
        CHECK(dw != NULL && wcscmp(dw, L"tcpip.example") == 0);
        pDnsFree(du8, DNS_FREE_FLAT_VAL);
        pDnsFree(dw, DNS_FREE_FLAT_VAL);
    }

    set_reg_sz(pRegCreate, pRegSet, pRegClose, kPolicySys, L"PrimaryDNSSuffix", L"syspol.example");
    {
        char *du8 = pGetPrimaryUtf8();
        WCHAR *dw = pGetPrimaryW();
        CHECK(du8 != NULL && strcmp(du8, "syspol.example") == 0);
        CHECK(dw != NULL && wcscmp(dw, L"syspol.example") == 0);
        pDnsFree(du8, DNS_FREE_FLAT_VAL);
        pDnsFree(dw, DNS_FREE_FLAT_VAL);
    }

    set_reg_sz(pRegCreate, pRegSet, pRegClose, kPolicyNt, L"PrimaryDomainName", L"ntpol.example");
    {
        char *du8 = pGetPrimaryUtf8();
        WCHAR *dw = pGetPrimaryW();
        CHECK(du8 != NULL && strcmp(du8, "ntpol.example") == 0);
        CHECK(dw != NULL && wcscmp(dw, L"ntpol.example") == 0);
        pDnsFree(du8, DNS_FREE_FLAT_VAL);
        pDnsFree(dw, DNS_FREE_FLAT_VAL);
    }

    del_reg_val(pRegOpen, pRegDel, pRegClose, kPolicyNt, L"PrimaryDomainName");
    del_reg_val(pRegOpen, pRegDel, pRegClose, kPolicySys, L"PrimaryDNSSuffix");
    del_reg_val(pRegOpen, pRegDel, pRegClose, kTcpipParams, L"Domain");

    /* 3. Negative pointer guards for DnsGetIpAddressList, DnsGetDnsServerList, and frees. */
    SetLastError(0);
    CHECK(pGetIpList(NULL) == 0u && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(pGetIpList((void **)(uintptr_t)0x1000u) == 0u && GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pGetServerList(NULL) == 0u && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(pGetServerList((void **)(uintptr_t)0x1000u) == 0u && GetLastError() == ERROR_INVALID_PARAMETER);

    {
        void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro_page != NULL);
        const uint64_t sentinel_val = 0xDEADBEEFCAFEBABEULL;
        memcpy(ro_page, &sentinel_val, sizeof(sentinel_val));
        DWORD old_prot = 0;
        CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot) != 0);

        SetLastError(0);
        CHECK(pGetIpList((void **)ro_page) == 0u && GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(pGetServerList((void **)ro_page) == 0u && GetLastError() == ERROR_INVALID_PARAMETER);

        uint64_t after_val = 0;
        memcpy(&after_val, ro_page, sizeof(after_val));
        CHECK(after_val == sentinel_val);
        CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) != 0);
    }

    SetLastError(sentinel_err);
    pFreeAdapterInfo(NULL);
    pFreeAdapterInfo((void *)(uintptr_t)0x1000u);
    pFreeSearchInfo(NULL);
    pFreeSearchInfo((void *)(uintptr_t)0x1000u);
    pFreeNetInfo(NULL);
    pFreeNetInfo((void *)(uintptr_t)0x1000u);
    CHECK(GetLastError() == sentinel_err);

    /* 4. DnsGetIpAddressList positive path (aligned + 1-byte unaligned output slot). */
    uint32_t expected_ips[MAX_EXPECTED_IPS];
    DWORD expected_ip_count = 0;
    char first_adapter_name[264];
    CHECK(collect_local_adapters(
        pGetAdaptersInfo,
        expected_ips,
        &expected_ip_count,
        first_adapter_name,
        sizeof(first_adapter_name)
    ) == 0);

    {
        unsigned char raw_slot[16];
        memset(raw_slot, 0xCC, sizeof(raw_slot));
        SetLastError(sentinel_err);
        DWORD count = pGetIpList((void **)(raw_slot + 1));
        CHECK(GetLastError() == sentinel_err);
        CHECK(count == expected_ip_count);
        CHECK(raw_slot[0] == 0xCCu && raw_slot[9] == 0xCCu);
        void *arr = NULL;
        memcpy(&arr, raw_slot + 1, sizeof(arr));
        if (count == 0u) {
            CHECK(arr == NULL);
        } else {
            CHECK(arr != NULL);
            CHECK(rd_u32(arr, 0) == count);
            for (DWORD i = 0; i < count; i++) {
                CHECK(rd_u32(arr, 4u + (size_t)i * 4u) == expected_ips[i]);
            }
            pDnsFree(arr, DNS_FREE_FLAT_VAL);
        }
    }

    /* 5. DnsGetDnsServerList, DnsGetSearchInformation, DnsGetNetworkInformation,
     *    DnsFreeSearchInformation, DnsFreeNetworkInformation, DnsFreeAdapterInformation. */
    if (first_adapter_name[0] != '\0') {
        WCHAR if_subkey[384];
        static const WCHAR kIfPrefix[] =
            L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\Interfaces\\";
        size_t pfx_len = wcslen(kIfPrefix);
        memcpy(if_subkey, kIfPrefix, pfx_len * sizeof(WCHAR));
        size_t an_len = strlen(first_adapter_name);
        CHECK(pfx_len + an_len + 1 < sizeof(if_subkey) / sizeof(if_subkey[0]));
        for (size_t i = 0; i < an_len; i++) {
            if_subkey[pfx_len + i] = (WCHAR)(unsigned char)first_adapter_name[i];
        }
        if_subkey[pfx_len + an_len] = 0;

        del_reg_val(pRegOpen, pRegDel, pRegClose, kTcpipParams, L"SearchList");
        set_reg_sz(pRegCreate, pRegSet, pRegClose, kTcpipParams, L"Domain", L"sub.corp.example");
        set_reg_dword(pRegCreate, pRegSet, pRegClose, kTcpipParams, L"UseDomainNameDevolution", 1u);
        set_reg_dword(pRegCreate, pRegSet, pRegClose, kTcpipParams, L"DomainNameDevolutionLevel", 2u);
        set_reg_sz(pRegCreate, pRegSet, pRegClose, if_subkey, L"NameServer", L"192.0.2.53,198.51.100.53");
        set_reg_sz(pRegCreate, pRegSet, pRegClose, if_subkey, L"Domain", L"nic.example");
        set_reg_dword(pRegCreate, pRegSet, pRegClose, if_subkey, L"EnableAdapterDomainNameRegistration", 1u);
        set_reg_dword(pRegCreate, pRegSet, pRegClose, if_subkey, L"DisableAdapterDomainName", 0u);
        set_reg_dword(pRegCreate, pRegSet, pRegClose, if_subkey, L"DisableDynamicUpdate", 0u);

        const uint32_t srv0 = make_ip_nbo(192, 0, 2, 53);
        const uint32_t srv1 = make_ip_nbo(198, 51, 100, 53);

        /* 5a. DnsGetDnsServerList (unaligned output pointer) */
        {
            unsigned char raw_slot[16];
            memset(raw_slot, 0xAA, sizeof(raw_slot));
            SetLastError(sentinel_err);
            DWORD scount = pGetServerList((void **)(raw_slot + 1));
            CHECK(GetLastError() == sentinel_err);
            CHECK(scount >= 2u);
            CHECK(raw_slot[0] == 0xAAu && raw_slot[9] == 0xAAu);
            void *sarr = NULL;
            memcpy(&sarr, raw_slot + 1, sizeof(sarr));
            CHECK(sarr != NULL);
            CHECK(rd_u32(sarr, 0) == scount);
            CHECK(rd_u32(sarr, 4) == srv0);
            CHECK(rd_u32(sarr, 8) == srv1);
            pDnsFree(sarr, DNS_FREE_FLAT_VAL);
        }

        /* 5b. DnsGetSearchInformation + DnsFreeSearchInformation */
        {
            SetLastError(sentinel_err);
            void *search = pGetSearchInfo();
            CHECK(GetLastError() == sentinel_err);
            CHECK(search != NULL);
            dns_search_info_hdr_64 shdr;
            memcpy(&shdr, search, sizeof(shdr));
            CHECK(shdr.pszPrimaryDomainName != NULL);
            CHECK(strcmp(shdr.pszPrimaryDomainName, "sub.corp.example") == 0);
            CHECK(shdr.cNameCount >= 3u);
            const char *s0 = (const char *)rd_uptr(search, sizeof(shdr) + 0u);
            const char *s1 = (const char *)rd_uptr(search, sizeof(shdr) + 8u);
            const char *s2 = (const char *)rd_uptr(search, sizeof(shdr) + 16u);
            CHECK(s0 != NULL && strcmp(s0, "sub.corp.example") == 0);
            CHECK(s1 != NULL && strcmp(s1, "nic.example") == 0);
            CHECK(s2 != NULL && strcmp(s2, "corp.example") == 0);
            pFreeSearchInfo(search);
        }

        /* 5c. DnsGetNetworkInformation + detached DnsFreeAdapterInformation + DnsFreeNetworkInformation */
        {
            SetLastError(sentinel_err);
            void *net = pGetNetInfo();
            CHECK(GetLastError() == sentinel_err);
            CHECK(net != NULL);
            dns_network_info_hdr_64 nhdr;
            memcpy(&nhdr, net, sizeof(nhdr));
            CHECK(nhdr.pSearchInformation != NULL);
            CHECK(nhdr.cAdapterCount >= 1u);

            void *adapter0 = (void *)rd_uptr(net, sizeof(nhdr));
            CHECK(adapter0 != NULL);
            dns_adapter_info_hdr_64 ahdr;
            memcpy(&ahdr, adapter0, sizeof(ahdr));
            CHECK(ahdr.pszAdapterName != NULL && strcmp(ahdr.pszAdapterName, first_adapter_name) == 0);
            CHECK(ahdr.pszDomain != NULL && strcmp(ahdr.pszDomain, "nic.example") == 0);
            CHECK((ahdr.dwInfoFlags & (DNS_FLAG_REG_ADAPTER_NAME | DNS_FLAG_DYNAMIC_UPDATE))
                == (DNS_FLAG_REG_ADAPTER_NAME | DNS_FLAG_DYNAMIC_UPDATE));
            CHECK(ahdr.cServerCount == 2u);

            dns_server_info_64 ds0, ds1;
            memcpy(&ds0, (const unsigned char *)adapter0 + sizeof(ahdr), sizeof(ds0));
            memcpy(&ds1, (const unsigned char *)adapter0 + sizeof(ahdr) + sizeof(ds0), sizeof(ds1));
            CHECK(ds0.ip_address == srv0 && ds0.priority == 0u);
            CHECK(ds1.ip_address == srv1 && ds1.priority == 0u);

            /* Detach adapter0 so both DnsFreeNetworkInformation and DnsFreeAdapterInformation
             * are directly exercised on runtime-allocated structures without double-free. */
            void *null_ptr = NULL;
            memcpy((unsigned char *)net + sizeof(nhdr), &null_ptr, sizeof(null_ptr));
            pFreeNetInfo(net);
            pFreeAdapterInfo(adapter0);
        }

        /* 5d. Explicit SearchList + DisableAdapterDomainName/DisableDynamicUpdate overrides */
        set_reg_sz(pRegCreate, pRegSet, pRegClose, kTcpipParams, L"SearchList", L"alpha.test.,beta.test");
        set_reg_dword(pRegCreate, pRegSet, pRegClose, if_subkey, L"DisableAdapterDomainName", 1u);
        set_reg_dword(pRegCreate, pRegSet, pRegClose, if_subkey, L"DisableDynamicUpdate", 1u);
        {
            void *search = pGetSearchInfo();
            CHECK(search != NULL);
            dns_search_info_hdr_64 shdr;
            memcpy(&shdr, search, sizeof(shdr));
            CHECK(shdr.cNameCount == 2u);
            const char *s0 = (const char *)rd_uptr(search, sizeof(shdr) + 0u);
            const char *s1 = (const char *)rd_uptr(search, sizeof(shdr) + 8u);
            CHECK(s0 != NULL && strcmp(s0, "alpha.test") == 0);
            CHECK(s1 != NULL && strcmp(s1, "beta.test") == 0);
            pFreeSearchInfo(search);

            void *net = pGetNetInfo();
            CHECK(net != NULL);
            void *adapter0 = (void *)rd_uptr(net, sizeof(dns_network_info_hdr_64));
            CHECK(adapter0 != NULL);
            dns_adapter_info_hdr_64 ahdr;
            memcpy(&ahdr, adapter0, sizeof(ahdr));
            CHECK(ahdr.pszDomain == NULL);
            CHECK((ahdr.dwInfoFlags & (DNS_FLAG_REG_ADAPTER_NAME | DNS_FLAG_DYNAMIC_UPDATE)) == 0u);
            pFreeNetInfo(net);
        }

        /* Clean up all guest registry test keys. */
        del_reg_val(pRegOpen, pRegDel, pRegClose, kTcpipParams, L"SearchList");
        del_reg_val(pRegOpen, pRegDel, pRegClose, kTcpipParams, L"Domain");
        del_reg_val(pRegOpen, pRegDel, pRegClose, kTcpipParams, L"UseDomainNameDevolution");
        del_reg_val(pRegOpen, pRegDel, pRegClose, kTcpipParams, L"DomainNameDevolutionLevel");
        del_reg_val(pRegOpen, pRegDel, pRegClose, if_subkey, L"NameServer");
        del_reg_val(pRegOpen, pRegDel, pRegClose, if_subkey, L"Domain");
        del_reg_val(pRegOpen, pRegDel, pRegClose, if_subkey, L"DisableAdapterDomainName");
        del_reg_val(pRegOpen, pRegDel, pRegClose, if_subkey, L"EnableAdapterDomainNameRegistration");
        del_reg_val(pRegOpen, pRegDel, pRegClose, if_subkey, L"DisableDynamicUpdate");
    }

    CHECK(FreeLibrary(iph));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(dns));
    puts("PASS zero_dns98");
    return 0;
}
