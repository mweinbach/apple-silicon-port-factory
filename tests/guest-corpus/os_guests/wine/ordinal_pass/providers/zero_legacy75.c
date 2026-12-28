// Dynamic Win64 guest test for historical dnsapi.dll export
// DnsGetIpAddressInfoList (verified against Microsoft XP SP3 5.1.2600.6089
// MSDL 4D6F3AFD27000 + PDB 244A6D008BFB40ACAB9C6AED7104E4FE2).
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>

typedef DWORD (WINAPI *DnsGetIpAddressInfoListFn)(void **);
typedef void  (WINAPI *DnsFreeFn)(void *, DWORD);
typedef DWORD (WINAPI *GetAdaptersInfoFn)(void *, ULONG *);

typedef struct {
    uint32_t ip_address;
    uint32_t subnet_mask;
} dns_addr_info;

#define DNS_FREE_FLAT_VAL            0u
#define MAX_DNS_ADDR_INFO            256u
#define MAX_ADAPTER_COUNT            64u
#define MAX_ADDRS_PER_ADAPTER        64u
#define IP_ADAPTER_INFO_SIZE         704u
#define IP_ADAPTER_INFO_ADDR_OFF     0x1B8u
#define IP_ADDR_STRING_SIZE          48u
#define IP_ADDR_STRING_IP_OFF        0x08u
#define IP_ADDR_STRING_MASK_OFF      0x18u
#define ERR_BUFFER_OVERFLOW_VAL      111UL
#define ERR_NO_DATA_VAL              232UL

static uintptr_t rd_uptr(const void *base, size_t off) {
    uintptr_t v = 0;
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

static int collect_expected_from_iphlpapi(
    GetAdaptersInfoFn pGetAdaptersInfo,
    dns_addr_info *out,
    DWORD *out_count
) {
    *out_count = 0;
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

    dns_addr_info per_adapter[MAX_ADAPTER_COUNT][MAX_ADDRS_PER_ADAPTER];
    DWORD per_count[MAX_ADAPTER_COUNT];
    DWORD adapter_total = 0;

    uintptr_t base = (uintptr_t)buf;
    uintptr_t end = base + (uintptr_t)sz;
    uintptr_t cur = base;

    while (cur != 0 && adapter_total < MAX_ADAPTER_COUNT) {
        CHECK(cur >= base && cur + IP_ADAPTER_INFO_SIZE <= end);
        uintptr_t next_adapter = rd_uptr((const void *)cur, 0);
        uintptr_t addr_cur = cur + IP_ADAPTER_INFO_ADDR_OFF;
        DWORD n = 0;

        while (addr_cur != 0 && n < MAX_ADDRS_PER_ADAPTER) {
            CHECK(addr_cur >= base && addr_cur + IP_ADDR_STRING_SIZE <= end);
            uintptr_t next_addr = rd_uptr((const void *)addr_cur, 0);
            const char *ip_s = (const char *)(addr_cur + IP_ADDR_STRING_IP_OFF);
            const char *mask_s = (const char *)(addr_cur + IP_ADDR_STRING_MASK_OFF);
            uint32_t ip = 0;
            if (parse_ipv4_nbo(ip_s, 16, &ip) && ip != 0u && ip != 0xFFFFFFFFu) {
                uint32_t mask = 0xFFFFFFFFu;
                (void)parse_ipv4_nbo(mask_s, 16, &mask);
                per_adapter[adapter_total][n].ip_address = ip;
                per_adapter[adapter_total][n].subnet_mask = mask;
                n++;
            }
            addr_cur = next_addr;
        }

        if (n > 0) {
            for (DWORD lo = 0, hi = n - 1; lo < hi; lo++, hi--) {
                dns_addr_info tmp = per_adapter[adapter_total][lo];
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
    for (DWORD a = 0; a < adapter_total && count < MAX_DNS_ADDR_INFO; a++) {
        out[count++] = per_adapter[a][0];
    }
    for (DWORD a = 0; a < adapter_total && count < MAX_DNS_ADDR_INFO; a++) {
        for (DWORD j = 1; j < per_count[a] && count < MAX_DNS_ADDR_INFO; j++) {
            out[count++] = per_adapter[a][j];
        }
    }
    *out_count = count;
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dns = LoadLibraryW(L"dnsapi.dll");
    HMODULE iph = LoadLibraryW(L"iphlpapi.dll");
    CHECK(k32 != NULL && dns != NULL && iph != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(dns) && is_port_builtin(iph));

    DnsGetIpAddressInfoListFn pGetIpAddressInfoList =
        (DnsGetIpAddressInfoListFn)(void *)GetProcAddress(dns, "DnsGetIpAddressInfoList");
    DnsFreeFn pDnsFree =
        (DnsFreeFn)(void *)GetProcAddress(dns, "DnsFree");
    GetAdaptersInfoFn pGetAdaptersInfo =
        (GetAdaptersInfoFn)(void *)GetProcAddress(iph, "GetAdaptersInfo");
    CHECK(pGetIpAddressInfoList != NULL);
    CHECK(pDnsFree != NULL);
    CHECK(pGetAdaptersInfo != NULL);

    /* 1. Negative paths: NULL, unmapped, and read-only output pointers. */
    SetLastError(0);
    CHECK(pGetIpAddressInfoList(NULL) == 0u);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(pGetIpAddressInfoList((void **)(uintptr_t)0x1000u) == 0u);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    {
        void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro_page != NULL);
        const uint64_t sentinel_val = 0xDEADBEEFCAFEBABEULL;
        memcpy(ro_page, &sentinel_val, sizeof(sentinel_val));
        DWORD old_prot = 0;
        CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot) != 0);

        SetLastError(0);
        CHECK(pGetIpAddressInfoList((void **)ro_page) == 0u);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        uint64_t after_val = 0;
        memcpy(&after_val, ro_page, sizeof(after_val));
        CHECK(after_val == sentinel_val);
        CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) != 0);
    }

    /* 2. Collect expected local IPv4 (ip, mask) entries via iphlpapi!GetAdaptersInfo. */
    dns_addr_info expected[MAX_DNS_ADDR_INFO];
    DWORD expected_count = 0;
    CHECK(collect_expected_from_iphlpapi(pGetAdaptersInfo, expected, &expected_count) == 0);

    /* 3. Positive path (aligned): verify count, entries, LastError preservation, and DnsFree. */
    const DWORD sentinel_err = 0x24681357UL;
    {
        void *list_ptr = (void *)(uintptr_t)0x55555555u;
        SetLastError(sentinel_err);
        DWORD count = pGetIpAddressInfoList(&list_ptr);
        CHECK(GetLastError() == sentinel_err);
        CHECK(count == expected_count);
        if (count == 0u) {
            CHECK(list_ptr == NULL);
        } else {
            CHECK(list_ptr != NULL);
            for (DWORD i = 0; i < count; i++) {
                dns_addr_info got;
                memcpy(&got, (const unsigned char *)list_ptr + (size_t)i * sizeof(dns_addr_info), sizeof(got));
                CHECK(got.ip_address == expected[i].ip_address);
                CHECK(got.subnet_mask == expected[i].subnet_mask);
                CHECK(got.ip_address != 0u && got.ip_address != 0xFFFFFFFFu);
            }
            pDnsFree(list_ptr, DNS_FREE_FLAT_VAL);
        }
    }

    /* 4. Positive path (1-byte unaligned output pointer with surrounding guard bytes). */
    {
        unsigned char raw_slot[16];
        memset(raw_slot, 0xCC, sizeof(raw_slot));
        SetLastError(sentinel_err);
        DWORD count = pGetIpAddressInfoList((void **)(raw_slot + 1));
        CHECK(GetLastError() == sentinel_err);
        CHECK(count == expected_count);
        CHECK(raw_slot[0] == 0xCCu && raw_slot[9] == 0xCCu);
        void *list_ptr = NULL;
        memcpy(&list_ptr, raw_slot + 1, sizeof(list_ptr));
        if (count == 0u) {
            CHECK(list_ptr == NULL);
        } else {
            CHECK(list_ptr != NULL);
            for (DWORD i = 0; i < count; i++) {
                dns_addr_info got;
                memcpy(&got, (const unsigned char *)list_ptr + (size_t)i * sizeof(dns_addr_info), sizeof(got));
                CHECK(got.ip_address == expected[i].ip_address);
                CHECK(got.subnet_mask == expected[i].subnet_mask);
            }
            pDnsFree(list_ptr, DNS_FREE_FLAT_VAL);
        }
    }

    CHECK(FreeLibrary(iph));
    CHECK(FreeLibrary(dns));
    puts("PASS zero_legacy75");
    return 0;
}
