// Dynamic Win64 guest checks for verified historical Server 2003 SP2 / XP SP3
// iphlpapi.dll legacy *FromStack and IsLocalAddress exports (17 exports):
//   AllocateAndGetArpEntTableFromStack  (2k3 RVA 0x007db7 / XP RVA 0x005c9c)
//   FlushIpNetTableFromStack            (2k3 RVA 0x00f01e / XP RVA 0x00e598)
//   GetBestInterfaceFromStack           (2k3 RVA 0x00490f / XP RVA 0x00e8a0)
//   GetBestRouteFromStack               (2k3 RVA 0x00e697 / XP RVA 0x00db87)
//   GetIcmpStatsFromStack               (2k3 RVA 0x00eca7 / XP RVA 0x00e221)
//   GetIfEntryFromStack                 (2k3 RVA 0x00312a / XP RVA 0x003b08)
//   GetIfTableFromStack                 (2k3 RVA 0x0031be / XP RVA 0x00505d)
//   GetIpAddrTableFromStack             (2k3 RVA 0x004a4f / XP RVA 0x003a6e)
//   GetIpForwardTableFromStack          (2k3 RVA 0x00651e / XP RVA 0x007131)
//   GetIpNetTableFromStack              (2k3 RVA 0x00e9fc / XP RVA 0x00dee7)
//   GetIpStatsFromStack                 (2k3 RVA 0x002d68 / XP RVA 0x002734)
//   GetTcpStatsFromStack                (2k3 RVA 0x00eebb / XP RVA 0x00e435)
//   GetTcpTableFromStack                (2k3 RVA 0x00e826 / XP RVA 0x00dd16)
//   GetUdpStatsFromStack                (2k3 RVA 0x00edb1 / XP RVA 0x00e32b)
//   GetUdpTableFromStack                (2k3 RVA 0x00e959 / XP RVA 0x00de44)
//   IsLocalAddress                      (2k3 RVA 0x00d40d / XP RVA 0x00c992)
//   NhpGetInterfaceIndexFromStack       (2k3 RVA 0x00e77a / XP RVA 0x00dc6a)
// Strictly guest-local IP producers/consumers; zero host network mutation.
#undef _WIN32_WINNT
#include "check.h"
#include <iphlpapi.h>
#include <stddef.h>
#include <stdint.h>

#ifndef ERROR_INVALID_DATA
#define ERROR_INVALID_DATA 13u
#endif
#ifndef ERROR_NO_DATA
#define ERROR_NO_DATA 232u
#endif
#ifndef ERROR_MORE_DATA
#define ERROR_MORE_DATA 234u
#endif
#ifndef ERROR_INVALID_ADDRESS
#define ERROR_INVALID_ADDRESS 487u
#endif
#ifndef HEAP_REALLOC_IN_PLACE_ONLY
#define HEAP_REALLOC_IN_PLACE_ONLY 0x00000010u
#endif

_Static_assert(sizeof(MIB_IFROW) == 0x35c, "MIB_IFROW size");
_Static_assert(sizeof(MIB_IPADDRROW) == 0x18, "MIB_IPADDRROW size");
_Static_assert(sizeof(MIB_IPFORWARDROW) == 0x38, "MIB_IPFORWARDROW size");
_Static_assert(sizeof(MIB_IPNETROW) == 0x18, "MIB_IPNETROW size");
_Static_assert(sizeof(MIB_TCPROW) == 0x14, "MIB_TCPROW size");
_Static_assert(sizeof(MIB_UDPROW) == 0x8, "MIB_UDPROW size");
_Static_assert(sizeof(MIB_ICMP) == 0x68, "MIB_ICMP size");
_Static_assert(sizeof(MIB_IPSTATS) == 0x5c, "MIB_IPSTATS size");
_Static_assert(sizeof(MIB_TCPSTATS) == 0x3c, "MIB_TCPSTATS size");
_Static_assert(sizeof(MIB_UDPSTATS) == 0x14, "MIB_UDPSTATS size");

typedef DWORD (WINAPI *is_local_address_fn)(DWORD);
typedef DWORD (WINAPI *alloc_arp_ent_fn)(DWORD **, DWORD *, HANDLE, DWORD, DWORD);
typedef DWORD (WINAPI *flush_ip_net_fn)(DWORD);
typedef DWORD (WINAPI *get_best_if_fn)(IPAddr, DWORD *);
typedef DWORD (WINAPI *get_best_route_fn)(DWORD, DWORD, PMIB_IPFORWARDROW);
typedef DWORD (WINAPI *get_stats_fn)(void *);
typedef DWORD (WINAPI *get_if_entry_stack_fn)(PMIB_IFROW, DWORD, BOOL);
typedef DWORD (WINAPI *get_if_entry_pub_fn)(PMIB_IFROW);
typedef DWORD (WINAPI *get_table_stack4_fn)(void *, DWORD, BOOL, BOOL);
typedef DWORD (WINAPI *get_table_stack3_fn)(void *, DWORD, BOOL);
typedef DWORD (WINAPI *get_table_pub_fn)(void *, PULONG, BOOL);
typedef DWORD (WINAPI *nhp_get_if_idx_fn)(LPCWSTR, DWORD *);
typedef DWORD (WINAPI *ip_net_row_fn)(const MIB_IPNETROW *);

#define BIND(mod, type, var, sym) \
    type var = (type)(void *)GetProcAddress(mod, #sym); \
    CHECK(var != NULL)

static uint32_t bswap32_u32(uint32_t v) {
    return ((v & 0x000000FFu) << 24)
         | ((v & 0x0000FF00u) << 8)
         | ((v & 0x00FF0000u) >> 8)
         | ((v & 0xFF000000u) >> 24);
}

static uint16_t bswap16_u16(uint16_t v) {
    return (uint16_t)(((v & 0x00FFu) << 8) | ((v & 0xFF00u) >> 8));
}

static uint32_t read_u32(const BYTE *src) {
    uint32_t v = 0;
    memcpy(&v, src, sizeof(v));
    return v;
}

static void write_u32(BYTE *dst, uint32_t v) {
    memcpy(dst, &v, sizeof(v));
}

static void *read_ptr(const BYTE *src) {
    void *p = NULL;
    memcpy(&p, src, sizeof(p));
    return p;
}

static void write_ptr(BYTE *dst, void *p) {
    memcpy(dst, &p, sizeof(p));
}

static BOOL all_bytes_eq(const BYTE *buf, size_t len, BYTE val) {
    for (size_t i = 0; i < len; i++) {
        if (buf[i] != val) {
            return FALSE;
        }
    }
    return TRUE;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ip = LoadLibraryW(L"iphlpapi.dll");
    CHECK(k32 != NULL && ip != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ip));

    /* Bind all 17 historical legacy exports. */
    BIND(ip, is_local_address_fn, pIsLocalAddress, IsLocalAddress);
    BIND(ip, alloc_arp_ent_fn, pAllocArpEnt, AllocateAndGetArpEntTableFromStack);
    BIND(ip, flush_ip_net_fn, pFlushIpNetFromStack, FlushIpNetTableFromStack);
    BIND(ip, get_best_if_fn, pGetBestIfFromStack, GetBestInterfaceFromStack);
    BIND(ip, get_best_route_fn, pGetBestRouteFromStack, GetBestRouteFromStack);
    BIND(ip, get_stats_fn, pGetIcmpStatsFromStack, GetIcmpStatsFromStack);
    BIND(ip, get_stats_fn, pGetIpStatsFromStack, GetIpStatsFromStack);
    BIND(ip, get_stats_fn, pGetTcpStatsFromStack, GetTcpStatsFromStack);
    BIND(ip, get_stats_fn, pGetUdpStatsFromStack, GetUdpStatsFromStack);
    BIND(ip, get_if_entry_stack_fn, pGetIfEntryFromStack, GetIfEntryFromStack);
    BIND(ip, get_table_stack4_fn, pGetIfTableFromStack, GetIfTableFromStack);
    BIND(ip, get_table_stack3_fn, pGetIpAddrTableFromStack, GetIpAddrTableFromStack);
    BIND(ip, get_table_stack3_fn, pGetIpForwardTableFromStack, GetIpForwardTableFromStack);
    BIND(ip, get_table_stack4_fn, pGetIpNetTableFromStack, GetIpNetTableFromStack);
    BIND(ip, get_table_stack3_fn, pGetTcpTableFromStack, GetTcpTableFromStack);
    BIND(ip, get_table_stack3_fn, pGetUdpTableFromStack, GetUdpTableFromStack);
    BIND(ip, nhp_get_if_idx_fn, pNhpGetIfIndexFromStack, NhpGetInterfaceIndexFromStack);

    /* Bind public counterparts for cross-checking. */
    BIND(ip, get_table_pub_fn, pGetIfTable, GetIfTable);
    BIND(ip, get_if_entry_pub_fn, pGetIfEntry, GetIfEntry);
    BIND(ip, get_table_pub_fn, pGetIpAddrTable, GetIpAddrTable);
    BIND(ip, get_table_pub_fn, pGetIpForwardTable, GetIpForwardTable);
    BIND(ip, get_table_pub_fn, pGetIpNetTable, GetIpNetTable);
    BIND(ip, get_table_pub_fn, pGetTcpTable, GetTcpTable);
    BIND(ip, get_table_pub_fn, pGetUdpTable, GetUdpTable);
    BIND(ip, get_best_if_fn, pGetBestInterface, GetBestInterface);
    BIND(ip, get_best_route_fn, pGetBestRoute, GetBestRoute);
    BIND(ip, get_stats_fn, pGetIpStatistics, GetIpStatistics);
    BIND(ip, ip_net_row_fn, pCreateIpNetEntry, CreateIpNetEntry);
    BIND(ip, ip_net_row_fn, pDeleteIpNetEntry, DeleteIpNetEntry);
    BIND(ip, nhp_get_if_idx_fn, pGetAdapterIndex, GetAdapterIndex);

    HANDLE proc_heap = GetProcessHeap();
    HANDLE priv_heap = HeapCreate(0, 0, 0);
    CHECK(proc_heap != NULL && priv_heap != NULL);

    void *const ptr_sentinel = (void *)(uintptr_t)0x13579BDF2468ACE0ULL;
    void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    write_ptr((BYTE *)ro_page, ptr_sentinel);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));

    /* 1. IsLocalAddress: 127.0.0.1 and every local IPv4 address -> 0; remote -> 487. */
    {
        const DWORD loopback_net = 0x0100007Fu; /* 127.0.0.1 */
        CHECK(pIsLocalAddress(loopback_net) == ERROR_SUCCESS);
        CHECK(pIsLocalAddress(0xFA6433C6u) == ERROR_INVALID_ADDRESS); /* 198.51.100.250 */
        CHECK(pIsLocalAddress(0u) == ERROR_INVALID_ADDRESS);
        CHECK(pIsLocalAddress(0xFFFFFFFFu) == ERROR_INVALID_ADDRESS);

        ULONG addr_sz = 0;
        CHECK(pGetIpAddrTable(NULL, &addr_sz, TRUE) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(addr_sz >= 4u + sizeof(MIB_IPADDRROW));
        PMIB_IPADDRTABLE ref = (PMIB_IPADDRTABLE)HeapAlloc(proc_heap, HEAP_ZERO_MEMORY, addr_sz);
        CHECK(ref != NULL);
        CHECK(pGetIpAddrTable(ref, &addr_sz, TRUE) == ERROR_SUCCESS);
        CHECK(ref->dwNumEntries >= 1u);
        for (DWORD i = 0; i < ref->dwNumEntries; i++) {
            CHECK(pIsLocalAddress(ref->table[i].dwAddr) == ERROR_SUCCESS);
        }

        /* 2. GetIpAddrTableFromStack: unaligned full buffer + ERROR_MORE_DATA on short size. */
        BYTE *raw = (BYTE *)HeapAlloc(proc_heap, 0, addr_sz + 2u);
        CHECK(raw != NULL);
        memset(raw, 0x44, addr_sz + 2u);
        CHECK(pGetIpAddrTableFromStack(raw + 1, 0u, TRUE) == ERROR_MORE_DATA);
        CHECK(all_bytes_eq(raw, addr_sz + 2u, 0x44u));
        CHECK(pGetIpAddrTableFromStack(raw + 1, 3u, TRUE) == ERROR_MORE_DATA);
        CHECK(all_bytes_eq(raw, addr_sz + 2u, 0x44u));
        CHECK(pGetIpAddrTableFromStack(raw + 1, addr_sz - 1u, TRUE) == ERROR_MORE_DATA);
        CHECK(all_bytes_eq(raw, addr_sz + 2u, 0x44u));

        CHECK(pGetIpAddrTableFromStack(raw + 1, addr_sz, TRUE) == ERROR_SUCCESS);
        CHECK(raw[0] == 0x44u && raw[addr_sz + 1u] == 0x44u);
        DWORD cnt = read_u32(raw + 1);
        CHECK(cnt == ref->dwNumEntries);
        for (DWORD i = 0; i < cnt; i++) {
            MIB_IPADDRROW r;
            memcpy(&r, raw + 5u + (size_t)i * sizeof(MIB_IPADDRROW), sizeof(r));
            CHECK(r.dwAddr == ref->table[i].dwAddr);
            if (i > 0) {
                MIB_IPADDRROW prev;
                memcpy(&prev, raw + 5u + (size_t)(i - 1u) * sizeof(MIB_IPADDRROW), sizeof(prev));
                CHECK(bswap32_u32(r.dwAddr) >= bswap32_u32(prev.dwAddr));
            }
        }
        CHECK(pGetIpAddrTableFromStack(NULL, addr_sz, TRUE) == ERROR_INVALID_PARAMETER);
        CHECK(pGetIpAddrTableFromStack((void *)(uintptr_t)0x1000u, addr_sz, TRUE) == ERROR_INVALID_PARAMETER);
        CHECK(pGetIpAddrTableFromStack(ro_page, 64u, TRUE) == ERROR_INVALID_PARAMETER);

        CHECK(HeapFree(proc_heap, 0, raw));
        CHECK(HeapFree(proc_heap, 0, ref));
    }

    /* 3. GetIfTableFromStack, GetIfEntryFromStack, and NhpGetInterfaceIndexFromStack. */
    DWORD lo_index = 0;
    {
        ULONG if_sz = 0;
        CHECK(pGetIfTable(NULL, &if_sz, TRUE) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(if_sz >= 4u + sizeof(MIB_IFROW));
        PMIB_IFTABLE ref = (PMIB_IFTABLE)HeapAlloc(proc_heap, HEAP_ZERO_MEMORY, if_sz);
        CHECK(ref != NULL);
        CHECK(pGetIfTable(ref, &if_sz, TRUE) == ERROR_SUCCESS);
        CHECK(ref->dwNumEntries >= 1u);

        BYTE *raw = (BYTE *)HeapAlloc(proc_heap, 0, if_sz + 2u);
        CHECK(raw != NULL);
        memset(raw, 0x77, if_sz + 2u);
        CHECK(pGetIfTableFromStack(raw + 1, if_sz, TRUE, TRUE) == ERROR_SUCCESS);
        CHECK(raw[0] == 0x77u && raw[if_sz + 1u] == 0x77u);
        DWORD cnt = read_u32(raw + 1);
        CHECK(cnt == ref->dwNumEntries);

        MIB_IFROW first_row;
        memset(&first_row, 0, sizeof(first_row));
        for (DWORD i = 0; i < cnt; i++) {
            MIB_IFROW r;
            memcpy(&r, raw + 5u + (size_t)i * sizeof(MIB_IFROW), sizeof(r));
            if (i == 0) {
                first_row = r;
            }
            if (i > 0) {
                MIB_IFROW prev;
                memcpy(&prev, raw + 5u + (size_t)(i - 1u) * sizeof(MIB_IFROW), sizeof(prev));
                CHECK(r.dwIndex >= prev.dwIndex);
            }
            if (r.dwType == IF_TYPE_SOFTWARE_LOOPBACK && lo_index == 0) {
                lo_index = r.dwIndex;
            }
        }
        CHECK(lo_index != 0u);

        /* Partial fill: 4-byte header -> ERROR_MORE_DATA with dwNumEntries == 0. */
        BYTE tiny[6];
        memset(tiny, 0x33, sizeof(tiny));
        CHECK(pGetIfTableFromStack(tiny + 1, 4u, TRUE, FALSE) == ERROR_MORE_DATA);
        CHECK(tiny[0] == 0x33u && tiny[5] == 0x33u && read_u32(tiny + 1) == 0u);

        /* Partial fill: 1 row when >= 2 interfaces exist -> ERROR_MORE_DATA, dwNumEntries == 1. */
        if (cnt >= 2u) {
            DWORD one_sz = 4u + (DWORD)sizeof(MIB_IFROW);
            BYTE *one = (BYTE *)HeapAlloc(proc_heap, 0, one_sz + 2u);
            CHECK(one != NULL);
            memset(one, 0x61, one_sz + 2u);
            CHECK(pGetIfTableFromStack(one + 1, one_sz, TRUE, FALSE) == ERROR_MORE_DATA);
            CHECK(one[0] == 0x61u && one[one_sz + 1u] == 0x61u);
            CHECK(read_u32(one + 1) == 1u);
            CHECK(HeapFree(proc_heap, 0, one));
        }

        BYTE sub[4];
        memset(sub, 0x99, sizeof(sub));
        CHECK(pGetIfTableFromStack(sub, 0u, FALSE, FALSE) == ERROR_MORE_DATA);
        CHECK(all_bytes_eq(sub, sizeof(sub), 0x99u));
        CHECK(pGetIfTableFromStack(sub, 3u, FALSE, FALSE) == ERROR_MORE_DATA);
        CHECK(all_bytes_eq(sub, sizeof(sub), 0x99u));
        CHECK(pGetIfTableFromStack(NULL, if_sz, FALSE, FALSE) == ERROR_INVALID_PARAMETER);
        CHECK(pGetIfTableFromStack((void *)(uintptr_t)0x1000u, if_sz, FALSE, FALSE) == ERROR_INVALID_PARAMETER);
        CHECK(pGetIfTableFromStack(ro_page, 64u, FALSE, FALSE) == ERROR_INVALID_PARAMETER);

        /* GetIfEntryFromStack: explicit adapter_index overrides garbage in row->dwIndex. */
        BYTE row_raw[sizeof(MIB_IFROW) + 2u];
        memset(row_raw, 0xEE, sizeof(row_raw));
        write_u32(row_raw + 1u + offsetof(MIB_IFROW, dwIndex), 0xDEADBEEFu);
        CHECK(pGetIfEntryFromStack((PMIB_IFROW)(void *)(row_raw + 1u), first_row.dwIndex, TRUE) == ERROR_SUCCESS);
        CHECK(row_raw[0] == 0xEEu && row_raw[sizeof(MIB_IFROW) + 1u] == 0xEEu);

        MIB_IFROW got_row;
        memcpy(&got_row, row_raw + 1u, sizeof(got_row));
        MIB_IFROW pub_row;
        memset(&pub_row, 0, sizeof(pub_row));
        pub_row.dwIndex = first_row.dwIndex;
        CHECK(pGetIfEntry(&pub_row) == ERROR_SUCCESS);
        CHECK(got_row.dwIndex == pub_row.dwIndex);
        CHECK(got_row.dwType == pub_row.dwType);
        CHECK(got_row.dwMtu == pub_row.dwMtu);
        CHECK(wcscmp(got_row.wszName, pub_row.wszName) == 0);

        CHECK(pGetIfEntryFromStack(NULL, first_row.dwIndex, FALSE) == ERROR_INVALID_PARAMETER);
        CHECK(pGetIfEntryFromStack((PMIB_IFROW)(uintptr_t)0x1000u, first_row.dwIndex, FALSE) == ERROR_INVALID_PARAMETER);
        CHECK(pGetIfEntryFromStack((PMIB_IFROW)ro_page, first_row.dwIndex, FALSE) == ERROR_INVALID_PARAMETER);
        CHECK(pGetIfEntryFromStack((PMIB_IFROW)(void *)(row_raw + 1u), 0u, FALSE) == ERROR_INVALID_DATA);
        CHECK(pGetIfEntryFromStack((PMIB_IFROW)(void *)(row_raw + 1u), 0x00FFFFFFu, TRUE) == ERROR_INVALID_DATA);

        /* NhpGetInterfaceIndexFromStack: exact + lowercase unaligned UTF-16, negative bounds. */
        DWORD pub_adapter_idx = 0;
        CHECK(pGetAdapterIndex(got_row.wszName, &pub_adapter_idx) == ERROR_SUCCESS);
        CHECK(pub_adapter_idx == got_row.dwIndex);

        size_t wlen = wcslen(got_row.wszName);
        BYTE *uname = (BYTE *)HeapAlloc(proc_heap, 0, (wlen + 1u) * 2u + 1u);
        CHECK(uname != NULL);
        for (size_t i = 0; i <= wlen; i++) {
            WCHAR c = got_row.wszName[i];
            if (c >= L'A' && c <= L'Z') {
                c = (WCHAR)(c - L'A' + L'a');
            }
            memcpy(uname + 1u + i * 2u, &c, 2u);
        }
        BYTE idx_raw[6];
        memset(idx_raw, 0x7E, sizeof(idx_raw));
        CHECK(pNhpGetIfIndexFromStack((LPCWSTR)(const void *)(uname + 1u), (DWORD *)(void *)(idx_raw + 1u)) == ERROR_SUCCESS);
        CHECK(idx_raw[0] == 0x7Eu && idx_raw[5] == 0x7Eu);
        CHECK(read_u32(idx_raw + 1u) == got_row.dwIndex);

        /* Overlength (> 507 WCHARs -> len*2 + 6 > 0x3fc) returns 87 without modifying *index. */
        WCHAR long_name[509];
        for (size_t i = 0; i < 508; i++) {
            long_name[i] = L'A';
        }
        long_name[508] = 0;
        DWORD sentinel_idx = 0xFEEDFACEu;
        CHECK(pNhpGetIfIndexFromStack(long_name, &sentinel_idx) == ERROR_INVALID_PARAMETER);
        CHECK(sentinel_idx == 0xFEEDFACEu);

        /* Unknown/malformed name returns 87 and clears *index to 0. */
        CHECK(pNhpGetIfIndexFromStack(L"\\DEVICE\\TCPIP_{00000000-0000-0000-0000-000000000000}", &sentinel_idx) == ERROR_INVALID_PARAMETER);
        CHECK(sentinel_idx == 0u);
        sentinel_idx = 0x12345678u;
        CHECK(pNhpGetIfIndexFromStack(L"not-a-device", &sentinel_idx) == ERROR_INVALID_PARAMETER);
        CHECK(sentinel_idx == 0u);

        sentinel_idx = 0xCAFEBABEu;
        CHECK(pNhpGetIfIndexFromStack(NULL, &sentinel_idx) == ERROR_INVALID_PARAMETER);
        CHECK(sentinel_idx == 0xCAFEBABEu);
        CHECK(pNhpGetIfIndexFromStack((LPCWSTR)(uintptr_t)0x1000u, &sentinel_idx) == ERROR_INVALID_PARAMETER);
        CHECK(sentinel_idx == 0xCAFEBABEu);
        CHECK(pNhpGetIfIndexFromStack(got_row.wszName, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pNhpGetIfIndexFromStack(got_row.wszName, (DWORD *)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);
        CHECK(pNhpGetIfIndexFromStack(got_row.wszName, (DWORD *)ro_page) == ERROR_INVALID_PARAMETER);

        CHECK(HeapFree(proc_heap, 0, uname));
        CHECK(HeapFree(proc_heap, 0, raw));
        CHECK(HeapFree(proc_heap, 0, ref));
    }

    /* 4. GetIpForwardTableFromStack: sorted full buffer + partial truncation + negatives. */
    {
        ULONG fwd_sz = 0;
        CHECK(pGetIpForwardTable(NULL, &fwd_sz, TRUE) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(fwd_sz >= 4u + sizeof(MIB_IPFORWARDROW));
        BYTE *raw = (BYTE *)HeapAlloc(proc_heap, 0, fwd_sz + 2u);
        CHECK(raw != NULL);
        memset(raw, 0x66, fwd_sz + 2u);
        CHECK(pGetIpForwardTableFromStack(raw + 1, fwd_sz, TRUE) == ERROR_SUCCESS);
        CHECK(raw[0] == 0x66u && raw[fwd_sz + 1u] == 0x66u);
        DWORD cnt = read_u32(raw + 1);
        CHECK(cnt >= 1u);
        for (DWORD i = 1; i < cnt; i++) {
            MIB_IPFORWARDROW prev, cur;
            memcpy(&prev, raw + 5u + (size_t)(i - 1u) * sizeof(MIB_IPFORWARDROW), sizeof(prev));
            memcpy(&cur, raw + 5u + (size_t)i * sizeof(MIB_IPFORWARDROW), sizeof(cur));
            uint32_t pd = bswap32_u32(prev.dwForwardDest);
            uint32_t cd = bswap32_u32(cur.dwForwardDest);
            if (cd == pd) {
                if (cur.dwForwardProto == prev.dwForwardProto) {
                    CHECK(bswap32_u32(cur.dwForwardNextHop) >= bswap32_u32(prev.dwForwardNextHop));
                } else {
                    CHECK(cur.dwForwardProto > prev.dwForwardProto);
                }
            } else {
                CHECK(cd > pd);
            }
        }

        BYTE tiny[6];
        memset(tiny, 0x22, sizeof(tiny));
        CHECK(pGetIpForwardTableFromStack(tiny + 1, 4u, TRUE) == ERROR_MORE_DATA);
        CHECK(tiny[0] == 0x22u && tiny[5] == 0x22u && read_u32(tiny + 1) == 0u);
        if (cnt >= 2u) {
            DWORD one_sz = 4u + (DWORD)sizeof(MIB_IPFORWARDROW);
            BYTE one[4u + sizeof(MIB_IPFORWARDROW) + 2u];
            memset(one, 0x29, sizeof(one));
            CHECK(pGetIpForwardTableFromStack(one + 1, one_sz, TRUE) == ERROR_MORE_DATA);
            CHECK(one[0] == 0x29u && one[one_sz + 1u] == 0x29u && read_u32(one + 1) == 1u);
        }
        CHECK(pGetIpForwardTableFromStack(NULL, fwd_sz, FALSE) == ERROR_INVALID_PARAMETER);
        CHECK(pGetIpForwardTableFromStack(ro_page, 64u, FALSE) == ERROR_INVALID_PARAMETER);
        CHECK(HeapFree(proc_heap, 0, raw));
    }

    /* 5. AllocateAndGetArpEntTableFromStack, GetIpNetTableFromStack, FlushIpNetTableFromStack. */
    {
        /* Negative flush checks */
        CHECK(pFlushIpNetFromStack(0u) == ERROR_INVALID_PARAMETER);
        CHECK(pFlushIpNetFromStack(0x00FFFFFFu) == ERROR_INVALID_PARAMETER);

        /* Baseline GetIpNetTableFromStack succeeds even when empty (0 entries != ERROR_NO_DATA). */
        ULONG net_sz = 0;
        CHECK(pGetIpNetTable(NULL, &net_sz, TRUE) == ERROR_INSUFFICIENT_BUFFER);
        if (net_sz < 4u) {
            net_sz = 4u;
        }
        BYTE *net_raw = (BYTE *)HeapAlloc(proc_heap, 0, net_sz + 2u);
        CHECK(net_raw != NULL);
        memset(net_raw, 0xBB, net_sz + 2u);
        CHECK(pGetIpNetTableFromStack(net_raw + 1, net_sz, TRUE, FALSE) == ERROR_SUCCESS);
        CHECK(net_raw[0] == 0xBBu && net_raw[net_sz + 1u] == 0xBBu);
        CHECK(HeapFree(proc_heap, 0, net_raw));

        /* Baseline AllocateAndGetArpEntTableFromStack with unaligned outputs on private heap. */
        BYTE ptr_slot[sizeof(DWORD *) + 2u];
        BYTE cnt_slot[sizeof(DWORD) + 2u];
        memset(ptr_slot, 0xA5, sizeof(ptr_slot));
        memset(cnt_slot, 0x5A, sizeof(cnt_slot));
        CHECK(pAllocArpEnt(
            (DWORD **)(void *)(ptr_slot + 1u),
            (DWORD *)(void *)(cnt_slot + 1u),
            priv_heap,
            HEAP_ZERO_MEMORY,
            0u
        ) == ERROR_SUCCESS);
        CHECK(ptr_slot[0] == 0xA5u && ptr_slot[sizeof(DWORD *) + 1u] == 0xA5u);
        CHECK(cnt_slot[0] == 0x5Au && cnt_slot[sizeof(DWORD) + 1u] == 0x5Au);
        DWORD *arp_ents = (DWORD *)read_ptr(ptr_slot + 1u);
        DWORD arp_cnt = read_u32(cnt_slot + 1u);
        CHECK(arp_ents != NULL);
        SIZE_T arp_sz = HeapSize(priv_heap, 0, arp_ents);
        CHECK(arp_sz != (SIZE_T)-1 && arp_sz >= 64u && arp_sz >= (SIZE_T)arp_cnt * sizeof(DWORD));
        CHECK(HeapFree(priv_heap, 0, arp_ents));

        /* Guest-local neighbour producer/consumer round-trip (zero host ARP mutation). */
        MIB_IPNETROW dyn_row;
        memset(&dyn_row, 0, sizeof(dyn_row));
        dyn_row.dwIndex = lo_index;
        dyn_row.dwPhysAddrLen = 6u;
        dyn_row.bPhysAddr[0] = 0x02u;
        dyn_row.bPhysAddr[5] = 0xAFu;
        dyn_row.dwAddr = 0xAF6433C6u; /* 198.51.100.175 */
        dyn_row.dwType = 3u;          /* dynamic */

        MIB_IPNETROW perm_row = dyn_row;
        perm_row.bPhysAddr[5] = 0xB0u;
        perm_row.dwAddr = 0xB06433C6u; /* 198.51.100.176 */
        perm_row.dwType = 4u;          /* static/permanent */

        DWORD create_rc = pCreateIpNetEntry(&dyn_row);
        CHECK(create_rc == ERROR_SUCCESS || create_rc == ERROR_ACCESS_DENIED);
        if (create_rc == ERROR_SUCCESS) {
            CHECK(pCreateIpNetEntry(&perm_row) == ERROR_SUCCESS);

            /* Both entries visible in GetIpNetTableFromStack; partial fill returns ERROR_MORE_DATA. */
            ULONG cur_sz = 0;
            CHECK(pGetIpNetTable(NULL, &cur_sz, TRUE) == ERROR_INSUFFICIENT_BUFFER);
            CHECK(cur_sz >= 4u + 2u * sizeof(MIB_IPNETROW));
            BYTE *buf = (BYTE *)HeapAlloc(proc_heap, 0, cur_sz + 2u);
            CHECK(buf != NULL);
            memset(buf, 0xC1, cur_sz + 2u);
            CHECK(pGetIpNetTableFromStack(buf + 1, cur_sz, TRUE, TRUE) == ERROR_SUCCESS);
            CHECK(buf[0] == 0xC1u && buf[cur_sz + 1u] == 0xC1u);
            DWORD n = read_u32(buf + 1);
            CHECK(n >= 2u);
            BOOL saw_dyn = FALSE;
            BOOL saw_perm = FALSE;
            for (DWORD i = 0; i < n; i++) {
                MIB_IPNETROW r;
                memcpy(&r, buf + 5u + (size_t)i * sizeof(MIB_IPNETROW), sizeof(r));
                if (r.dwIndex == lo_index && r.dwAddr == dyn_row.dwAddr) saw_dyn = TRUE;
                if (r.dwIndex == lo_index && r.dwAddr == perm_row.dwAddr) saw_perm = TRUE;
                if (i > 0) {
                    MIB_IPNETROW prev;
                    memcpy(&prev, buf + 5u + (size_t)(i - 1u) * sizeof(MIB_IPNETROW), sizeof(prev));
                    if (r.dwIndex == prev.dwIndex) {
                        CHECK(bswap32_u32(r.dwAddr) >= bswap32_u32(prev.dwAddr));
                    } else {
                        CHECK(r.dwIndex > prev.dwIndex);
                    }
                }
            }
            CHECK(saw_dyn && saw_perm);

            /* Partial fill holding 1 row -> ERROR_MORE_DATA with dwNumEntries == 1. */
            BYTE one[4u + sizeof(MIB_IPNETROW) + 2u];
            memset(one, 0xC2, sizeof(one));
            CHECK(pGetIpNetTableFromStack(one + 1, 4u + (DWORD)sizeof(MIB_IPNETROW), TRUE, FALSE) == ERROR_MORE_DATA);
            CHECK(one[0] == 0xC2u && one[4u + sizeof(MIB_IPNETROW) + 1u] == 0xC2u);
            CHECK(read_u32(one + 1) == 1u);

            /* AllocateAndGetArpEntTableFromStack includes lo_index while it has ARP entries. */
            DWORD *ents = NULL;
            DWORD ent_cnt = 0;
            CHECK(pAllocArpEnt(&ents, &ent_cnt, priv_heap, 0u, 0u) == ERROR_SUCCESS);
            CHECK(ents != NULL && ent_cnt >= 1u);
            BOOL saw_lo_ent = FALSE;
            for (DWORD i = 0; i < ent_cnt; i++) {
                if (ents[i] == lo_index) saw_lo_ent = TRUE;
            }
            CHECK(saw_lo_ent);
            CHECK(HeapFree(priv_heap, 0, ents));

            /* FlushIpNetTableFromStack removes dynamic entry and retains permanent entry. */
            CHECK(pFlushIpNetFromStack(lo_index) == ERROR_SUCCESS);
            CHECK(pGetIpNetTableFromStack(buf + 1, cur_sz, TRUE, TRUE) == ERROR_SUCCESS);
            DWORD n2 = read_u32(buf + 1);
            saw_dyn = FALSE;
            saw_perm = FALSE;
            for (DWORD i = 0; i < n2; i++) {
                MIB_IPNETROW r;
                memcpy(&r, buf + 5u + (size_t)i * sizeof(MIB_IPNETROW), sizeof(r));
                if (r.dwIndex == lo_index && r.dwAddr == dyn_row.dwAddr) saw_dyn = TRUE;
                if (r.dwIndex == lo_index && r.dwAddr == perm_row.dwAddr) saw_perm = TRUE;
            }
            CHECK(!saw_dyn && saw_perm);
            CHECK(pDeleteIpNetEntry(&perm_row) == ERROR_SUCCESS);
            CHECK(HeapFree(proc_heap, 0, buf));
        } else {
            CHECK(pFlushIpNetFromStack(lo_index) == ERROR_ACCESS_DENIED);
        }

        /* Negative AllocateAndGetArpEntTableFromStack & GetIpNetTableFromStack checks. */
        DWORD *out_p = (DWORD *)ptr_sentinel;
        DWORD out_c = 0x11223344u;
        CHECK(pAllocArpEnt(NULL, &out_c, priv_heap, 0u, 0u) == ERROR_INVALID_PARAMETER);
        CHECK(out_c == 0x11223344u);
        CHECK(pAllocArpEnt(&out_p, NULL, priv_heap, 0u, 0u) == ERROR_INVALID_PARAMETER);
        CHECK(out_p == (DWORD *)ptr_sentinel);
        CHECK(pAllocArpEnt((DWORD **)ro_page, &out_c, priv_heap, 0u, 0u) == ERROR_INVALID_PARAMETER);
        CHECK(pAllocArpEnt(&out_p, (DWORD *)ro_page, priv_heap, 0u, 0u) == ERROR_INVALID_PARAMETER);
        CHECK(pAllocArpEnt(&out_p, &out_c, NULL, 0u, 0u) == ERROR_INVALID_PARAMETER);
        CHECK(out_p == (DWORD *)ptr_sentinel && out_c == 0x11223344u);

        HANDLE dead_heap = HeapCreate(0, 0, 0);
        CHECK(dead_heap != NULL && HeapDestroy(dead_heap));
        CHECK(pAllocArpEnt(&out_p, &out_c, (HANDLE)(uintptr_t)0x1234u, 0u, 0u) == ERROR_NOT_ENOUGH_MEMORY);
        CHECK(out_p == NULL && out_c == 0u);
        out_p = (DWORD *)ptr_sentinel;
        out_c = 77u;
        CHECK(pAllocArpEnt(&out_p, &out_c, dead_heap, 0u, 0u) == ERROR_NOT_ENOUGH_MEMORY);
        CHECK(out_p == NULL && out_c == 0u);

        CHECK(pGetIpNetTableFromStack(NULL, 64u, FALSE, FALSE) == ERROR_INVALID_PARAMETER);
        CHECK(pGetIpNetTableFromStack(ro_page, 64u, FALSE, FALSE) == ERROR_INVALID_PARAMETER);
    }

    /* 6. GetTcpTableFromStack & GetUdpTableFromStack. */
    {
        ULONG tcp_sz = 0;
        CHECK(pGetTcpTable(NULL, &tcp_sz, TRUE) == ERROR_INSUFFICIENT_BUFFER);
        if (tcp_sz < 4u) tcp_sz = 4u;
        BYTE *raw = (BYTE *)HeapAlloc(proc_heap, 0, tcp_sz + 2u);
        CHECK(raw != NULL);
        memset(raw, 0xCC, tcp_sz + 2u);
        CHECK(pGetTcpTableFromStack(raw + 1, 3u, TRUE) == ERROR_MORE_DATA);
        CHECK(all_bytes_eq(raw, tcp_sz + 2u, 0xCCu));
        if (tcp_sz > 4u) {
            CHECK(pGetTcpTableFromStack(raw + 1, tcp_sz - 1u, TRUE) == ERROR_MORE_DATA);
            CHECK(all_bytes_eq(raw, tcp_sz + 2u, 0xCCu));
        }
        CHECK(pGetTcpTableFromStack(raw + 1, tcp_sz, TRUE) == ERROR_SUCCESS);
        CHECK(raw[0] == 0xCCu && raw[tcp_sz + 1u] == 0xCCu);
        DWORD cnt = read_u32(raw + 1);
        for (DWORD i = 1; i < cnt; i++) {
            MIB_TCPROW prev, cur;
            memcpy(&prev, raw + 5u + (size_t)(i - 1u) * sizeof(MIB_TCPROW), sizeof(prev));
            memcpy(&cur, raw + 5u + (size_t)i * sizeof(MIB_TCPROW), sizeof(cur));
            uint32_t pla = bswap32_u32(prev.dwLocalAddr);
            uint32_t cla = bswap32_u32(cur.dwLocalAddr);
            if (cla == pla) {
                CHECK(bswap16_u16((uint16_t)cur.dwLocalPort) >= bswap16_u16((uint16_t)prev.dwLocalPort));
            } else {
                CHECK(cla > pla);
            }
        }
        CHECK(pGetTcpTableFromStack(NULL, tcp_sz, TRUE) == ERROR_INVALID_PARAMETER);
        CHECK(pGetTcpTableFromStack(ro_page, 64u, TRUE) == ERROR_INVALID_PARAMETER);
        CHECK(HeapFree(proc_heap, 0, raw));
    }
    {
        ULONG udp_sz = 0;
        CHECK(pGetUdpTable(NULL, &udp_sz, TRUE) == ERROR_INSUFFICIENT_BUFFER);
        if (udp_sz < 4u) udp_sz = 4u;
        BYTE *raw = (BYTE *)HeapAlloc(proc_heap, 0, udp_sz + 2u);
        CHECK(raw != NULL);
        memset(raw, 0xDD, udp_sz + 2u);
        CHECK(pGetUdpTableFromStack(raw + 1, 3u, TRUE) == ERROR_MORE_DATA);
        CHECK(all_bytes_eq(raw, udp_sz + 2u, 0xDDu));
        if (udp_sz > 4u) {
            CHECK(pGetUdpTableFromStack(raw + 1, udp_sz - 1u, TRUE) == ERROR_MORE_DATA);
            CHECK(all_bytes_eq(raw, udp_sz + 2u, 0xDDu));
        }
        CHECK(pGetUdpTableFromStack(raw + 1, udp_sz, TRUE) == ERROR_SUCCESS);
        CHECK(raw[0] == 0xDDu && raw[udp_sz + 1u] == 0xDDu);
        DWORD cnt = read_u32(raw + 1);
        for (DWORD i = 1; i < cnt; i++) {
            MIB_UDPROW prev, cur;
            memcpy(&prev, raw + 5u + (size_t)(i - 1u) * sizeof(MIB_UDPROW), sizeof(prev));
            memcpy(&cur, raw + 5u + (size_t)i * sizeof(MIB_UDPROW), sizeof(cur));
            uint32_t pla = bswap32_u32(prev.dwLocalAddr);
            uint32_t cla = bswap32_u32(cur.dwLocalAddr);
            if (cla == pla) {
                CHECK(bswap16_u16((uint16_t)cur.dwLocalPort) >= bswap16_u16((uint16_t)prev.dwLocalPort));
            } else {
                CHECK(cla > pla);
            }
        }
        CHECK(pGetUdpTableFromStack(NULL, udp_sz, TRUE) == ERROR_INVALID_PARAMETER);
        CHECK(pGetUdpTableFromStack(ro_page, 64u, TRUE) == ERROR_INVALID_PARAMETER);
        CHECK(HeapFree(proc_heap, 0, raw));
    }

    /* 7. GetBestInterfaceFromStack & GetBestRouteFromStack. */
    {
        const DWORD loopback_net = 0x0100007Fu;
        DWORD pub_if = 0;
        CHECK(pGetBestInterface(loopback_net, &pub_if) == ERROR_SUCCESS);
        BYTE if_raw[6];
        memset(if_raw, 0xAA, sizeof(if_raw));
        CHECK(pGetBestIfFromStack(loopback_net, (DWORD *)(void *)(if_raw + 1u)) == ERROR_SUCCESS);
        CHECK(if_raw[0] == 0xAAu && if_raw[5] == 0xAAu);
        CHECK(read_u32(if_raw + 1u) == pub_if);
        CHECK(pGetBestIfFromStack(loopback_net, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pGetBestIfFromStack(loopback_net, (DWORD *)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);
        CHECK(pGetBestIfFromStack(loopback_net, (DWORD *)ro_page) == ERROR_INVALID_PARAMETER);

        MIB_IPFORWARDROW pub_route;
        memset(&pub_route, 0, sizeof(pub_route));
        CHECK(pGetBestRoute(loopback_net, 0u, &pub_route) == ERROR_SUCCESS);
        BYTE rt_raw[sizeof(MIB_IPFORWARDROW) + 2u];
        memset(rt_raw, 0x55, sizeof(rt_raw));
        CHECK(pGetBestRouteFromStack(loopback_net, 0u, (PMIB_IPFORWARDROW)(void *)(rt_raw + 1u)) == ERROR_SUCCESS);
        CHECK(rt_raw[0] == 0x55u && rt_raw[sizeof(MIB_IPFORWARDROW) + 1u] == 0x55u);
        CHECK(memcmp(rt_raw + 1u, &pub_route, sizeof(pub_route)) == 0);
        CHECK(pGetBestRouteFromStack(loopback_net, 0u, NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pGetBestRouteFromStack(loopback_net, 0u, (PMIB_IPFORWARDROW)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);
        CHECK(pGetBestRouteFromStack(loopback_net, 0u, (PMIB_IPFORWARDROW)ro_page) == ERROR_INVALID_PARAMETER);
    }

    /* 8. Get{Icmp,Ip,Tcp,Udp}StatsFromStack: exact unaligned sizes & negative pointers. */
    {
        BYTE icmp_raw[sizeof(MIB_ICMP) + 2u];
        BYTE ip_raw[sizeof(MIB_IPSTATS) + 2u];
        BYTE tcp_raw[sizeof(MIB_TCPSTATS) + 2u];
        BYTE udp_raw[sizeof(MIB_UDPSTATS) + 2u];
        memset(icmp_raw, 0x21, sizeof(icmp_raw));
        memset(ip_raw, 0x22, sizeof(ip_raw));
        memset(tcp_raw, 0x23, sizeof(tcp_raw));
        memset(udp_raw, 0x24, sizeof(udp_raw));

        CHECK(pGetIcmpStatsFromStack(icmp_raw + 1u) == ERROR_SUCCESS);
        CHECK(pGetIpStatsFromStack(ip_raw + 1u) == ERROR_SUCCESS);
        CHECK(pGetTcpStatsFromStack(tcp_raw + 1u) == ERROR_SUCCESS);
        CHECK(pGetUdpStatsFromStack(udp_raw + 1u) == ERROR_SUCCESS);
        CHECK(icmp_raw[0] == 0x21u && icmp_raw[sizeof(MIB_ICMP) + 1u] == 0x21u);
        CHECK(ip_raw[0] == 0x22u && ip_raw[sizeof(MIB_IPSTATS) + 1u] == 0x22u);
        CHECK(tcp_raw[0] == 0x23u && tcp_raw[sizeof(MIB_TCPSTATS) + 1u] == 0x23u);
        CHECK(udp_raw[0] == 0x24u && udp_raw[sizeof(MIB_UDPSTATS) + 1u] == 0x24u);

        MIB_IPSTATS pub_ip, got_ip;
        memset(&pub_ip, 0, sizeof(pub_ip));
        CHECK(pGetIpStatistics(&pub_ip) == ERROR_SUCCESS);
        memcpy(&got_ip, ip_raw + 1u, sizeof(got_ip));
        CHECK(got_ip.dwNumIf >= 1u && got_ip.dwNumAddr >= 1u && got_ip.dwNumRoutes >= 1u);
        CHECK(got_ip.dwNumIf == pub_ip.dwNumIf);
        CHECK(got_ip.dwNumAddr == pub_ip.dwNumAddr);

        get_stats_fn stats_fns[4] = {
            pGetIcmpStatsFromStack,
            pGetIpStatsFromStack,
            pGetTcpStatsFromStack,
            pGetUdpStatsFromStack,
        };
        for (size_t i = 0; i < 4; i++) {
            CHECK(stats_fns[i](NULL) == ERROR_INVALID_PARAMETER);
            CHECK(stats_fns[i]((void *)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);
            CHECK(stats_fns[i](ro_page) == ERROR_INVALID_PARAMETER);
        }
    }

    CHECK(read_ptr((const BYTE *)ro_page) == ptr_sentinel);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(HeapDestroy(priv_heap));
    CHECK(FreeLibrary(ip));
    puts("PASS zero_stack75");
    return 0;
}
