// Dynamic Win64 guest test for Windows 2000 dnsapi.dll registration-policy exports:
// DnsEnableDynamicRegistration, DnsDisableDynamicRegistration,
// DnsIsDynamicRegistrationEnabled, DnsEnableAdapterDomainNameRegistration,
// DnsDisableAdapterDomainNameRegistration, DnsIsAdapterDomainNameRegistrationEnabled,
// DnsGetMaxNumberOfAddressesToRegister, and DnsSetMaxNumberOfAddressesToRegister,
// plus real dnsapi.dll consumers (DnsGetNetworkInformation and DnsQueryConfig).
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>
#include <wchar.h>

typedef void  (WINAPI *DnsVoidAdapterFn)(LPCWSTR);
typedef BOOL  (WINAPI *DnsBoolAdapterFn)(LPCWSTR);
typedef DWORD (WINAPI *DnsGetMaxAddrFn)(LPCWSTR);
typedef BOOL  (WINAPI *DnsSetMaxAddrFn)(LPCWSTR, DWORD);
typedef void *(WINAPI *DnsGetNetworkInformationFn)(void);
typedef void  (WINAPI *DnsFreeNetworkInformationFn)(void *);
typedef LONG  (WINAPI *DnsQueryConfigFn)(DWORD, DWORD, LPCWSTR, void *, void *, DWORD *);
typedef DWORD (WINAPI *GetAdaptersInfoFn)(void *, ULONG *);

typedef LONG (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, HKEY *);
typedef LONG (WINAPI *RegQueryValueExWFn)(HKEY, LPCWSTR, DWORD *, DWORD *, BYTE *, DWORD *);
typedef LONG (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegDeleteKeyWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegCloseKeyFn)(HKEY);

#define DNS_CFG_PRIMARY_HOST_REG_ENABLED    9u
#define DNS_CFG_ADAPTER_HOST_REG_ENABLED    10u
#define DNS_CFG_ADDR_REG_MAX_COUNT          11u

#define DNS_FLAG_REG_ADAPTER_NAME           0x00000010u
#define DNS_FLAG_DYNAMIC_UPDATE             0x00000020u

#define ERR_BUFFER_OVERFLOW_VAL             111UL
#define ERR_NO_DATA_VAL                     232UL
#define IP_ADAPTER_INFO_SIZE                704u
#define IP_ADAPTER_INFO_NAME_OFF            0x00Cu
#define DNS_NET_INFO_HDR_SIZE               0x10u
#define DNS_ADAPTER_INFO_FLAGS_OFF          0x20u

static uintptr_t rd_uptr(const void *base, size_t off) {
    uintptr_t v = 0;
    memcpy(&v, (const unsigned char *)base + off, sizeof(v));
    return v;
}

static DWORD rd_u32(const void *base, size_t off) {
    DWORD v = 0;
    memcpy(&v, (const unsigned char *)base + off, sizeof(v));
    return v;
}

static void wr_u32(void *base, size_t off, DWORD v) {
    memcpy((unsigned char *)base + off, &v, sizeof(v));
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

static void set_reg_sz(
    RegCreateKeyExWFn pCreate,
    RegSetValueExWFn pSet,
    RegCloseKeyFn pClose,
    LPCWSTR subkey,
    LPCWSTR name,
    LPCWSTR value
) {
    HKEY hk = NULL;
    if (pCreate(HKEY_LOCAL_MACHINE, subkey, 0, NULL, 0, KEY_WRITE, NULL, &hk, NULL) == ERROR_SUCCESS
        && hk != NULL) {
        DWORD cb = (DWORD)((wcslen(value) + 1) * sizeof(WCHAR));
        (void)pSet(hk, name, 0, REG_SZ, (const BYTE *)value, cb);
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

static void make_unaligned_wide(unsigned char *buf, size_t cap, LPCWSTR src) {
    size_t units = wcslen(src) + 1;
    size_t bytes = units * sizeof(WCHAR);
    if (1 + bytes + 1 > cap) {
        return;
    }
    buf[0] = 0xCCu;
    memcpy(buf + 1, src, bytes);
    buf[1 + bytes] = 0xCCu;
}

static int find_first_adapter_name(
    GetAdaptersInfoFn pGetAdaptersInfo,
    char *out_name,
    size_t out_cap
) {
    out_name[0] = '\0';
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
    CHECK(rc == ERROR_SUCCESS && buf != NULL && sz >= IP_ADAPTER_INFO_SIZE);
    const char *aname = (const char *)(buf + IP_ADAPTER_INFO_NAME_OFF);
    size_t len = 0;
    while (len + 1 < out_cap && len < 260u && aname[len] != '\0') {
        out_name[len] = aname[len];
        len++;
    }
    out_name[len] = '\0';
    HeapFree(GetProcessHeap(), 0, buf);
    return 0;
}

int main(void) {
    static const WCHAR kTcpipParams[] =
        L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters";
    static const WCHAR kIfPrefix[] =
        L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\Interfaces\\";
    static const WCHAR kTestAdapter[] = L"{POLICY107-GUEST-NIC}";
    static const WCHAR kTestIfKey[] =
        L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters\\Interfaces\\{POLICY107-GUEST-NIC}";

    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dns = LoadLibraryW(L"dnsapi.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE iph = LoadLibraryW(L"iphlpapi.dll");
    CHECK(k32 != NULL && dns != NULL && adv != NULL && iph != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(dns)
        && is_port_builtin(adv) && is_port_builtin(iph));

    DnsVoidAdapterFn pEnableDyn =
        (DnsVoidAdapterFn)(void *)GetProcAddress(dns, "DnsEnableDynamicRegistration");
    DnsVoidAdapterFn pDisableDyn =
        (DnsVoidAdapterFn)(void *)GetProcAddress(dns, "DnsDisableDynamicRegistration");
    DnsBoolAdapterFn pIsDyn =
        (DnsBoolAdapterFn)(void *)GetProcAddress(dns, "DnsIsDynamicRegistrationEnabled");
    DnsVoidAdapterFn pEnableDom =
        (DnsVoidAdapterFn)(void *)GetProcAddress(dns, "DnsEnableAdapterDomainNameRegistration");
    DnsVoidAdapterFn pDisableDom =
        (DnsVoidAdapterFn)(void *)GetProcAddress(dns, "DnsDisableAdapterDomainNameRegistration");
    DnsBoolAdapterFn pIsDom =
        (DnsBoolAdapterFn)(void *)GetProcAddress(dns, "DnsIsAdapterDomainNameRegistrationEnabled");
    DnsGetMaxAddrFn pGetMaxAddr =
        (DnsGetMaxAddrFn)(void *)GetProcAddress(dns, "DnsGetMaxNumberOfAddressesToRegister");
    DnsSetMaxAddrFn pSetMaxAddr =
        (DnsSetMaxAddrFn)(void *)GetProcAddress(dns, "DnsSetMaxNumberOfAddressesToRegister");
    DnsGetNetworkInformationFn pGetNetInfo =
        (DnsGetNetworkInformationFn)(void *)GetProcAddress(dns, "DnsGetNetworkInformation");
    DnsFreeNetworkInformationFn pFreeNetInfo =
        (DnsFreeNetworkInformationFn)(void *)GetProcAddress(dns, "DnsFreeNetworkInformation");
    DnsQueryConfigFn pQueryConfig =
        (DnsQueryConfigFn)(void *)GetProcAddress(dns, "DnsQueryConfig");
    GetAdaptersInfoFn pGetAdaptersInfo =
        (GetAdaptersInfoFn)(void *)GetProcAddress(iph, "GetAdaptersInfo");

    RegCreateKeyExWFn pRegCreate =
        (RegCreateKeyExWFn)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    RegOpenKeyExWFn pRegOpen =
        (RegOpenKeyExWFn)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    RegQueryValueExWFn pRegQuery =
        (RegQueryValueExWFn)(void *)GetProcAddress(adv, "RegQueryValueExW");
    RegSetValueExWFn pRegSet =
        (RegSetValueExWFn)(void *)GetProcAddress(adv, "RegSetValueExW");
    RegDeleteValueWFn pRegDelVal =
        (RegDeleteValueWFn)(void *)GetProcAddress(adv, "RegDeleteValueW");
    RegDeleteKeyWFn pRegDelKey =
        (RegDeleteKeyWFn)(void *)GetProcAddress(adv, "RegDeleteKeyW");
    RegCloseKeyFn pRegClose =
        (RegCloseKeyFn)(void *)GetProcAddress(adv, "RegCloseKey");

    CHECK(pEnableDyn && pDisableDyn && pIsDyn);
    CHECK(pEnableDom && pDisableDom && pIsDom);
    CHECK(pGetMaxAddr && pSetMaxAddr);
    CHECK(pGetNetInfo && pFreeNetInfo && pQueryConfig && pGetAdaptersInfo);
    CHECK(pRegCreate && pRegOpen && pRegQuery && pRegSet && pRegDelVal && pRegDelKey && pRegClose);

    /* Clean starting state. */
    del_reg_val(pRegOpen, pRegDelVal, pRegClose, kTcpipParams, L"DisableDynamicUpdate");
    del_reg_val(pRegOpen, pRegDelVal, pRegClose, kTcpipParams, L"RegistrationEnabled");
    del_reg_val(pRegOpen, pRegDelVal, pRegClose, kTcpipParams, L"EnableAdapterDomainNameRegistration");
    del_reg_val(pRegOpen, pRegDelVal, pRegClose, kTcpipParams, L"RegisterAdapterName");
    del_reg_val(pRegOpen, pRegDelVal, pRegClose, kTcpipParams, L"MaxNumberOfAddressesToRegister");
    del_reg_val(pRegOpen, pRegDelVal, pRegClose, kTcpipParams, L"RegistrationMaxAddressCount");
    (void)pRegDelKey(HKEY_LOCAL_MACHINE, kTestIfKey);

    const DWORD sentinel_err = 0x13572468UL;
    unsigned char unaligned_adapter_buf[128];
    make_unaligned_wide(unaligned_adapter_buf, sizeof(unaligned_adapter_buf), kTestAdapter);
    LPCWSTR unaligned_adapter = (LPCWSTR)(unaligned_adapter_buf + 1);

    /* 1. Global (NULL) dynamic registration positive path + DnsQueryConfig(9) consumer. */
    SetLastError(sentinel_err);
    CHECK(pIsDyn(NULL) == TRUE);
    CHECK(GetLastError() == sentinel_err);

    SetLastError(sentinel_err);
    pDisableDyn(NULL);
    CHECK(GetLastError() == sentinel_err);
    {
        DWORD reg_val = 99u;
        CHECK(read_reg_dword(pRegOpen, pRegQuery, pRegClose, kTcpipParams, L"DisableDynamicUpdate", &reg_val));
        CHECK(reg_val == 1u);
    }
    CHECK(pIsDyn(NULL) == FALSE);
    {
        DWORD qval = 99u;
        DWORD qlen = sizeof(qval);
        CHECK(pQueryConfig(DNS_CFG_PRIMARY_HOST_REG_ENABLED, 0u, NULL, NULL, &qval, &qlen) == ERROR_SUCCESS);
        CHECK(qlen == 4u && qval == 0u);
    }

    SetLastError(sentinel_err);
    pEnableDyn(NULL);
    CHECK(GetLastError() == sentinel_err);
    {
        DWORD reg_val = 99u;
        CHECK(read_reg_dword(pRegOpen, pRegQuery, pRegClose, kTcpipParams, L"DisableDynamicUpdate", &reg_val));
        CHECK(reg_val == 0u);
    }
    CHECK(pIsDyn(NULL) == TRUE);
    {
        DWORD qval = 99u;
        DWORD qlen = sizeof(qval);
        CHECK(pQueryConfig(DNS_CFG_PRIMARY_HOST_REG_ENABLED, 0u, NULL, NULL, &qval, &qlen) == ERROR_SUCCESS);
        CHECK(qlen == 4u && qval == 1u);
    }

    /* 2. Per-adapter dynamic registration (unaligned wide name) + wrong-type fallback. */
    SetLastError(sentinel_err);
    CHECK(pIsDyn(unaligned_adapter) == TRUE);
    CHECK(GetLastError() == sentinel_err);

    pDisableDyn(unaligned_adapter);
    {
        DWORD reg_val = 99u;
        CHECK(read_reg_dword(pRegOpen, pRegQuery, pRegClose, kTestIfKey, L"DisableDynamicUpdate", &reg_val));
        CHECK(reg_val == 1u);
    }
    CHECK(pIsDyn(unaligned_adapter) == FALSE);
    CHECK(pIsDyn(NULL) == TRUE);
    {
        DWORD qval = 99u;
        DWORD qlen = sizeof(qval);
        CHECK(pQueryConfig(DNS_CFG_PRIMARY_HOST_REG_ENABLED, 0u, unaligned_adapter, NULL, &qval, &qlen) == ERROR_SUCCESS);
        CHECK(qlen == 4u && qval == 0u);
    }

    pEnableDyn(unaligned_adapter);
    CHECK(pIsDyn(unaligned_adapter) == TRUE);
    set_reg_sz(pRegCreate, pRegSet, pRegClose, kTestIfKey, L"DisableDynamicUpdate", L"bad-type");
    CHECK(pIsDyn(unaligned_adapter) == TRUE);

    /* Remove key so section 3 starts with a missing adapter key. */
    (void)pRegDelKey(HKEY_LOCAL_MACHINE, kTestIfKey);

    /* 3. Adapter domain name registration (NULL no-op/FALSE + per-adapter toggle + DnsQueryConfig(10)). */
    SetLastError(sentinel_err);
    pEnableDom(NULL);
    pDisableDom(NULL);
    CHECK(pIsDom(NULL) == FALSE);
    CHECK(GetLastError() == sentinel_err);
    {
        DWORD dummy = 0u;
        CHECK(!read_reg_dword(pRegOpen, pRegQuery, pRegClose, kTcpipParams, L"EnableAdapterDomainNameRegistration", &dummy));
    }

    SetLastError(sentinel_err);
    CHECK(pIsDom(unaligned_adapter) == FALSE);
    CHECK(pGetMaxAddr(unaligned_adapter) == 0u);
    CHECK(GetLastError() == sentinel_err);

    SetLastError(sentinel_err);
    pEnableDom(unaligned_adapter);
    CHECK(GetLastError() == sentinel_err);
    {
        DWORD reg_val = 99u;
        CHECK(read_reg_dword(pRegOpen, pRegQuery, pRegClose, kTestIfKey, L"EnableAdapterDomainNameRegistration", &reg_val));
        CHECK(reg_val == 1u);
    }
    CHECK(pIsDom(unaligned_adapter) == TRUE);
    {
        DWORD qval = 99u;
        DWORD qlen = sizeof(qval);
        CHECK(pQueryConfig(DNS_CFG_ADAPTER_HOST_REG_ENABLED, 0u, unaligned_adapter, NULL, &qval, &qlen) == ERROR_SUCCESS);
        CHECK(qlen == 4u && qval == 1u);
    }

    /* Key exists now, MaxNumberOfAddressesToRegister absent -> Win2000 default 1. */
    SetLastError(sentinel_err);
    CHECK(pGetMaxAddr(unaligned_adapter) == 1u);
    CHECK(GetLastError() == sentinel_err);

    pDisableDom(unaligned_adapter);
    {
        DWORD reg_val = 99u;
        CHECK(read_reg_dword(pRegOpen, pRegQuery, pRegClose, kTestIfKey, L"EnableAdapterDomainNameRegistration", &reg_val));
        CHECK(reg_val == 0u);
    }
    CHECK(pIsDom(unaligned_adapter) == FALSE);
    {
        DWORD qval = 99u;
        DWORD qlen = sizeof(qval);
        CHECK(pQueryConfig(DNS_CFG_ADAPTER_HOST_REG_ENABLED, 0u, unaligned_adapter, NULL, &qval, &qlen) == ERROR_SUCCESS);
        CHECK(qlen == 4u && qval == 0u);
    }

    set_reg_sz(pRegCreate, pRegSet, pRegClose, kTestIfKey, L"EnableAdapterDomainNameRegistration", L"1");
    CHECK(pIsDom(unaligned_adapter) == FALSE);

    /* 4. MaxNumberOfAddressesToRegister (NULL, explicit 0, 6, 0x12345678, wrong type, delete val/key, DnsQueryConfig(11)). */
    SetLastError(sentinel_err);
    CHECK(pGetMaxAddr(NULL) == 0u);
    CHECK(pSetMaxAddr(NULL, 4u) == FALSE);
    CHECK(GetLastError() == sentinel_err);

    SetLastError(sentinel_err);
    CHECK(pSetMaxAddr(unaligned_adapter, 0u) == TRUE);
    CHECK(GetLastError() == sentinel_err);
    CHECK(pGetMaxAddr(unaligned_adapter) == 0u);
    {
        DWORD qval = 99u;
        DWORD qlen = sizeof(qval);
        CHECK(pQueryConfig(DNS_CFG_ADDR_REG_MAX_COUNT, 0u, unaligned_adapter, NULL, &qval, &qlen) == ERROR_SUCCESS);
        CHECK(qlen == 4u && qval == 0u);
    }

    CHECK(pSetMaxAddr(unaligned_adapter, 6u) == TRUE);
    CHECK(pGetMaxAddr(unaligned_adapter) == 6u);

    /* Unaligned DnsQueryConfig(11) size probe, ERROR_MORE_DATA, and positive write. */
    {
        unsigned char raw_len[8];
        unsigned char raw_val[8];
        memset(raw_len, 0xAA, sizeof(raw_len));
        memset(raw_val, 0xBB, sizeof(raw_val));
        wr_u32(raw_len, 1, 0u);
        CHECK(pQueryConfig(DNS_CFG_ADDR_REG_MAX_COUNT, 0u, unaligned_adapter, NULL, NULL, (DWORD *)(raw_len + 1)) == ERROR_SUCCESS);
        CHECK(rd_u32(raw_len, 1) == 4u && raw_len[0] == 0xAAu && raw_len[5] == 0xAAu);

        wr_u32(raw_len, 1, 2u);
        CHECK(pQueryConfig(DNS_CFG_ADDR_REG_MAX_COUNT, 0u, unaligned_adapter, NULL, raw_val + 1, (DWORD *)(raw_len + 1)) == ERROR_MORE_DATA);
        CHECK(rd_u32(raw_len, 1) == 4u);

        wr_u32(raw_len, 1, 4u);
        CHECK(pQueryConfig(DNS_CFG_ADDR_REG_MAX_COUNT, 0u, unaligned_adapter, NULL, raw_val + 1, (DWORD *)(raw_len + 1)) == ERROR_SUCCESS);
        CHECK(rd_u32(raw_val, 1) == 6u && raw_val[0] == 0xBBu && raw_val[5] == 0xBBu);
    }

    CHECK(pSetMaxAddr(unaligned_adapter, 0x12345678u) == TRUE);
    CHECK(pGetMaxAddr(unaligned_adapter) == 0x12345678u);

    set_reg_sz(pRegCreate, pRegSet, pRegClose, kTestIfKey, L"MaxNumberOfAddressesToRegister", L"bad");
    CHECK(pGetMaxAddr(unaligned_adapter) == 1u);
    del_reg_val(pRegOpen, pRegDelVal, pRegClose, kTestIfKey, L"MaxNumberOfAddressesToRegister");
    CHECK(pGetMaxAddr(unaligned_adapter) == 1u);
    (void)pRegDelKey(HKEY_LOCAL_MACHINE, kTestIfKey);
    CHECK(pGetMaxAddr(unaligned_adapter) == 0u);

    /* 5. Negative pointer, guard-page, traversal, and overlong checks across all 8 exports + DnsQueryConfig. */
    {
        unsigned char *two_pages = (unsigned char *)VirtualAlloc(
            NULL, 8192, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(two_pages != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(two_pages + 4096, 4096, PAGE_NOACCESS, &old_prot) != 0);
        /* Unterminated wide prefix straddling into PAGE_NOACCESS. */
        WCHAR *straddle = (WCHAR *)(two_pages + 4096 - 4);
        straddle[0] = L'A';
        straddle[1] = L'B';

        WCHAR overlong[270];
        for (size_t i = 0; i < 269; i++) {
            overlong[i] = L'X';
        }
        overlong[269] = 0;

        LPCWSTR bad_ptrs[] = {
            (LPCWSTR)(uintptr_t)0x1000u,
            (LPCWSTR)(two_pages + 4096),
            straddle,
            L"",
            L"..\\Parameters",
            L"nested\\adapter",
            L"nested/adapter",
            overlong,
        };
        const size_t bad_count = sizeof(bad_ptrs) / sizeof(bad_ptrs[0]);
        for (size_t i = 0; i < bad_count; i++) {
            LPCWSTR bp = bad_ptrs[i];

            SetLastError(0);
            CHECK(pIsDyn(bp) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
            SetLastError(0);
            pEnableDyn(bp);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
            SetLastError(0);
            pDisableDyn(bp);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

            SetLastError(0);
            CHECK(pIsDom(bp) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);
            SetLastError(0);
            pEnableDom(bp);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
            SetLastError(0);
            pDisableDom(bp);
            CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

            SetLastError(0);
            CHECK(pGetMaxAddr(bp) == 0u && GetLastError() == ERROR_INVALID_PARAMETER);
            SetLastError(0);
            CHECK(pSetMaxAddr(bp, 3u) == FALSE && GetLastError() == ERROR_INVALID_PARAMETER);

            DWORD qval = 0u;
            DWORD qlen = sizeof(qval);
            CHECK(pQueryConfig(DNS_CFG_ADDR_REG_MAX_COUNT, 0u, bp, NULL, &qval, &qlen) == ERROR_INVALID_PARAMETER);
        }

        /* Read-only output page rejected by DnsQueryConfig without mutating page. */
        DWORD sentinel_ro = 0xDEADBEEFu;
        memcpy(two_pages, &sentinel_ro, sizeof(sentinel_ro));
        CHECK(VirtualProtect(two_pages, 4096, PAGE_READONLY, &old_prot) != 0);
        DWORD qlen = 4u;
        CHECK(pQueryConfig(DNS_CFG_ADDR_REG_MAX_COUNT, 0u, NULL, NULL, two_pages, &qlen) == ERROR_INVALID_PARAMETER);
        CHECK(pQueryConfig(DNS_CFG_ADDR_REG_MAX_COUNT, 0u, NULL, NULL, &qlen, (DWORD *)two_pages) == ERROR_INVALID_PARAMETER);
        CHECK(rd_u32(two_pages, 0) == sentinel_ro);

        CHECK(VirtualFree(two_pages, 0, MEM_RELEASE) != 0);
    }

    /* 6. Live dns98::DnsGetNetworkInformation consumer test on the first local adapter. */
    char first_adapter_name[264];
    CHECK(find_first_adapter_name(pGetAdaptersInfo, first_adapter_name, sizeof(first_adapter_name)) == 0);
    if (first_adapter_name[0] != '\0') {
        WCHAR first_w[264];
        WCHAR first_key[384];
        size_t an_len = strlen(first_adapter_name);
        size_t pfx_len = wcslen(kIfPrefix);
        CHECK(an_len + 1 < sizeof(first_w) / sizeof(first_w[0]));
        CHECK(pfx_len + an_len + 1 < sizeof(first_key) / sizeof(first_key[0]));
        memcpy(first_key, kIfPrefix, pfx_len * sizeof(WCHAR));
        for (size_t i = 0; i < an_len; i++) {
            WCHAR wc = (WCHAR)(unsigned char)first_adapter_name[i];
            first_w[i] = wc;
            first_key[pfx_len + i] = wc;
        }
        first_w[an_len] = 0;
        first_key[pfx_len + an_len] = 0;

        del_reg_val(pRegOpen, pRegDelVal, pRegClose, first_key, L"DisableAdapterDomainName");
        set_reg_sz(pRegCreate, pRegSet, pRegClose, first_key, L"NameServer", L"192.0.2.53");

        pEnableDom(first_w);
        pEnableDyn(first_w);
        {
            void *net = pGetNetInfo();
            CHECK(net != NULL);
            void *adapter0 = (void *)rd_uptr(net, DNS_NET_INFO_HDR_SIZE);
            CHECK(adapter0 != NULL);
            DWORD flags = rd_u32(adapter0, DNS_ADAPTER_INFO_FLAGS_OFF);
            CHECK((flags & (DNS_FLAG_REG_ADAPTER_NAME | DNS_FLAG_DYNAMIC_UPDATE))
                == (DNS_FLAG_REG_ADAPTER_NAME | DNS_FLAG_DYNAMIC_UPDATE));
            pFreeNetInfo(net);
        }

        pDisableDom(first_w);
        pDisableDyn(first_w);
        {
            void *net = pGetNetInfo();
            CHECK(net != NULL);
            void *adapter0 = (void *)rd_uptr(net, DNS_NET_INFO_HDR_SIZE);
            CHECK(adapter0 != NULL);
            DWORD flags = rd_u32(adapter0, DNS_ADAPTER_INFO_FLAGS_OFF);
            CHECK((flags & (DNS_FLAG_REG_ADAPTER_NAME | DNS_FLAG_DYNAMIC_UPDATE)) == 0u);
            pFreeNetInfo(net);
        }

        del_reg_val(pRegOpen, pRegDelVal, pRegClose, first_key, L"NameServer");
        del_reg_val(pRegOpen, pRegDelVal, pRegClose, first_key, L"EnableAdapterDomainNameRegistration");
        del_reg_val(pRegOpen, pRegDelVal, pRegClose, first_key, L"DisableDynamicUpdate");
    }

    del_reg_val(pRegOpen, pRegDelVal, pRegClose, kTcpipParams, L"DisableDynamicUpdate");
    (void)pRegDelKey(HKEY_LOCAL_MACHINE, kTestIfKey);

    CHECK(FreeLibrary(iph));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(dns));
    puts("PASS zero_policy107");
    return 0;
}
