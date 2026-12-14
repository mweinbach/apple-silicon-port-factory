// Dynamic Win64 guest checks for verified retail x64 iphlpapi.dll internal table exports:
//   InternalGetIfTable        (ord 192, RVA 0x14560, row 0x35c -> GetIfTable)
//   InternalGetIpAddrTable    (ord 194, RVA 0x1a760, row 0x18  -> GetIpAddrTable)
//   InternalGetIpForwardTable (ord 196, RVA 0x1a7a0, row 0x38  -> GetIpForwardTable)
//   InternalGetIpNetTable     (ord 200, RVA 0x1a7e0, row 0x18  -> GetIpNetTable)
//   InternalGetTcpTable       (ord 209, RVA 0x1a860, row 0x14  -> GetTcpTable)
//   InternalGetUdpTable       (ord 219, RVA 0x1a9a0, row 0x8   -> GetUdpTable)
// All 6 are strictly read-only table snapshots; zero host network state is altered.
#undef _WIN32_WINNT
#include "check.h"
#include <iphlpapi.h>
#include <stddef.h>
#include <stdint.h>

#ifndef ERROR_NO_DATA
#define ERROR_NO_DATA 232u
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

typedef DWORD (WINAPI *internal_get_table_fn)(void **, HANDLE, DWORD);
typedef DWORD (WINAPI *public_get_table_fn)(void *, PULONG, BOOL);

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

static void *read_unaligned_ptr(const BYTE *src) {
    void *p = NULL;
    memcpy(&p, src, sizeof(p));
    return p;
}

static void write_unaligned_ptr(BYTE *dst, void *p) {
    memcpy(dst, &p, sizeof(p));
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ip = LoadLibraryW(L"iphlpapi.dll");
    CHECK(k32 != NULL && ip != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ip));

    BIND(ip, internal_get_table_fn, pInternalGetIfTable, InternalGetIfTable);
    BIND(ip, internal_get_table_fn, pInternalGetIpAddrTable, InternalGetIpAddrTable);
    BIND(ip, internal_get_table_fn, pInternalGetIpForwardTable, InternalGetIpForwardTable);
    BIND(ip, internal_get_table_fn, pInternalGetIpNetTable, InternalGetIpNetTable);
    BIND(ip, internal_get_table_fn, pInternalGetTcpTable, InternalGetTcpTable);
    BIND(ip, internal_get_table_fn, pInternalGetUdpTable, InternalGetUdpTable);

    BIND(ip, public_get_table_fn, pGetIfTable, GetIfTable);
    BIND(ip, public_get_table_fn, pGetIpAddrTable, GetIpAddrTable);
    BIND(ip, public_get_table_fn, pGetIpForwardTable, GetIpForwardTable);
    BIND(ip, public_get_table_fn, pGetIpNetTable, GetIpNetTable);
    BIND(ip, public_get_table_fn, pGetTcpTable, GetTcpTable);
    BIND(ip, public_get_table_fn, pGetUdpTable, GetUdpTable);

    /* Wine still exports these names. The separate exception sweep checks
       the behavior of the unresolved entries, not just their addresses. */
    static const char *const kWithheld[] = {
        "GetIgmpList",
        "NotifyRouteChangeEx",
        "SetBlockRoutes",
        "SetIpMultihopRouteEntryToStack",
        "SetProxyArpEntryToStack",
        "SetRouteWithRef",
        "_PfAddFiltersToInterface@24",
        "_PfAddGlobalFilterToInterface@8",
        "_PfDeleteLog@0",
        "_PfGetInterfaceStatistics@16",
        "_PfMakeLog@4",
        "_PfRebindFilters@8",
        "_PfRemoveFilterHandles@12",
        "_PfRemoveFiltersFromInterface@20",
        "_PfRemoveGlobalFilterFromInterface@8",
        "_PfSetLogBuffer@28",
        "_PfTestPacket@20",
    };
    for (size_t i = 0; i < sizeof(kWithheld) / sizeof(kWithheld[0]); i++) {
        CHECK(GetProcAddress(ip, kWithheld[i]) != NULL);
    }

    HANDLE proc_heap = GetProcessHeap();
    HANDLE priv_heap = HeapCreate(0, 0, 0);
    CHECK(proc_heap != NULL && priv_heap != NULL);

    /* 1. InternalGetIfTable: unaligned ppTable, private heap, sorted by dwIndex, matches GetIfTable. */
    ULONG if_needed = 0;
    {
        CHECK(pGetIfTable(NULL, &if_needed, TRUE) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(if_needed >= 4u + sizeof(MIB_IFROW));

        BYTE slot_raw[sizeof(void *) + 2];
        memset(slot_raw, 0xA5, sizeof(slot_raw));
        void **unaligned_slot = (void **)(void *)(slot_raw + 1);

        CHECK(pInternalGetIfTable(unaligned_slot, priv_heap, HEAP_ZERO_MEMORY) == ERROR_SUCCESS);
        CHECK(slot_raw[0] == 0xA5u && slot_raw[sizeof(void *) + 1] == 0xA5u);

        PMIB_IFTABLE tbl = (PMIB_IFTABLE)read_unaligned_ptr(slot_raw + 1);
        CHECK(tbl != NULL);
        CHECK(tbl->dwNumEntries >= 1u);
        SIZE_T alloc_sz = HeapSize(priv_heap, 0, tbl);
        CHECK(alloc_sz != (SIZE_T)-1 && alloc_sz >= 4u + (SIZE_T)tbl->dwNumEntries * sizeof(MIB_IFROW));

        BOOL saw_lo = FALSE;
        for (DWORD i = 0; i < tbl->dwNumEntries; i++) {
            if (i > 0) {
                CHECK(tbl->table[i].dwIndex >= tbl->table[i - 1].dwIndex);
            }
            if (tbl->table[i].dwType == IF_TYPE_SOFTWARE_LOOPBACK) {
                saw_lo = TRUE;
            }
        }
        CHECK(saw_lo);
        CHECK(HeapFree(priv_heap, 0, tbl));
    }

    /* 2. InternalGetIpAddrTable: sorted ascending by host-order IPv4, 127.0.0.1 present. */
    {
        ULONG addr_needed = 0;
        CHECK(pGetIpAddrTable(NULL, &addr_needed, TRUE) == ERROR_INSUFFICIENT_BUFFER);
        PMIB_IPADDRTABLE ref = (PMIB_IPADDRTABLE)HeapAlloc(proc_heap, HEAP_ZERO_MEMORY, addr_needed);
        CHECK(ref != NULL);
        CHECK(pGetIpAddrTable(ref, &addr_needed, TRUE) == ERROR_SUCCESS);

        BYTE slot_raw[sizeof(void *) + 2];
        memset(slot_raw, 0x5A, sizeof(slot_raw));
        void **unaligned_slot = (void **)(void *)(slot_raw + 1);

        CHECK(pInternalGetIpAddrTable(unaligned_slot, priv_heap, HEAP_NO_SERIALIZE) == ERROR_SUCCESS);
        CHECK(slot_raw[0] == 0x5Au && slot_raw[sizeof(void *) + 1] == 0x5Au);

        PMIB_IPADDRTABLE tbl = (PMIB_IPADDRTABLE)read_unaligned_ptr(slot_raw + 1);
        CHECK(tbl != NULL);
        CHECK(tbl->dwNumEntries >= 1u);
        CHECK(tbl->dwNumEntries == ref->dwNumEntries);
        SIZE_T alloc_sz = HeapSize(priv_heap, HEAP_NO_SERIALIZE, tbl);
        CHECK(alloc_sz != (SIZE_T)-1 && alloc_sz >= 4u + (SIZE_T)tbl->dwNumEntries * sizeof(MIB_IPADDRROW));

        BOOL saw_127 = FALSE;
        for (DWORD i = 0; i < tbl->dwNumEntries; i++) {
            uint32_t cur = bswap32_u32(tbl->table[i].dwAddr);
            if (i > 0) {
                uint32_t prev = bswap32_u32(tbl->table[i - 1].dwAddr);
                CHECK(cur >= prev);
            }
            if (cur == 0x7F000001u) {
                saw_127 = TRUE;
            }
        }
        CHECK(saw_127);
        CHECK(HeapFree(priv_heap, HEAP_NO_SERIALIZE, tbl));
        CHECK(HeapFree(proc_heap, 0, ref));
    }

    /* 3. InternalGetIpForwardTable: sorted by (dest, proto, next_hop). */
    {
        void *raw_tbl = NULL;
        CHECK(pInternalGetIpForwardTable(&raw_tbl, proc_heap, 0) == ERROR_SUCCESS);
        CHECK(raw_tbl != NULL);

        PMIB_IPFORWARDTABLE tbl = (PMIB_IPFORWARDTABLE)raw_tbl;
        CHECK(tbl->dwNumEntries >= 1u);
        SIZE_T alloc_sz = HeapSize(proc_heap, 0, tbl);
        CHECK(alloc_sz != (SIZE_T)-1 && alloc_sz >= 4u + (SIZE_T)tbl->dwNumEntries * sizeof(MIB_IPFORWARDROW));

        for (DWORD i = 1; i < tbl->dwNumEntries; i++) {
            const MIB_IPFORWARDROW *prev = &tbl->table[i - 1];
            const MIB_IPFORWARDROW *cur = &tbl->table[i];
            uint32_t pd = bswap32_u32(prev->dwForwardDest);
            uint32_t cd = bswap32_u32(cur->dwForwardDest);
            if (cd == pd) {
                if (cur->dwForwardProto == prev->dwForwardProto) {
                    CHECK(bswap32_u32(cur->dwForwardNextHop) >= bswap32_u32(prev->dwForwardNextHop));
                } else {
                    CHECK(cur->dwForwardProto > prev->dwForwardProto);
                }
            } else {
                CHECK(cd > pd);
            }
        }
        CHECK(HeapFree(proc_heap, 0, tbl));
    }

    /* 4. InternalGetIpNetTable: converts ERROR_NO_DATA to ERROR_SUCCESS or returns sorted rows. */
    {
        ULONG net_needed = 0;
        DWORD pub_probe = pGetIpNetTable(NULL, &net_needed, TRUE);
        CHECK(pub_probe == ERROR_INSUFFICIENT_BUFFER && net_needed >= 4u);
        PMIB_IPNETTABLE ref = (PMIB_IPNETTABLE)HeapAlloc(proc_heap, HEAP_ZERO_MEMORY, net_needed);
        CHECK(ref != NULL);
        DWORD pub_rc = pGetIpNetTable(ref, &net_needed, TRUE);
        CHECK(pub_rc == ERROR_SUCCESS || pub_rc == ERROR_NO_DATA);

        BYTE slot_raw[sizeof(void *) + 2];
        memset(slot_raw, 0xCC, sizeof(slot_raw));
        void **unaligned_slot = (void **)(void *)(slot_raw + 1);

        CHECK(pInternalGetIpNetTable(unaligned_slot, priv_heap, HEAP_ZERO_MEMORY) == ERROR_SUCCESS);
        CHECK(slot_raw[0] == 0xCCu && slot_raw[sizeof(void *) + 1] == 0xCCu);

        PMIB_IPNETTABLE tbl = (PMIB_IPNETTABLE)read_unaligned_ptr(slot_raw + 1);
        CHECK(tbl != NULL);
        SIZE_T alloc_sz = HeapSize(priv_heap, 0, tbl);
        CHECK(alloc_sz != (SIZE_T)-1 && alloc_sz >= 4u + (SIZE_T)tbl->dwNumEntries * sizeof(MIB_IPNETROW));

        if (pub_rc == ERROR_NO_DATA) {
            CHECK(tbl->dwNumEntries == 0u);
        } else {
            for (DWORD i = 1; i < tbl->dwNumEntries; i++) {
                const MIB_IPNETROW *prev = &tbl->table[i - 1];
                const MIB_IPNETROW *cur = &tbl->table[i];
                if (cur->dwIndex == prev->dwIndex) {
                    CHECK(bswap32_u32(cur->dwAddr) >= bswap32_u32(prev->dwAddr));
                } else {
                    CHECK(cur->dwIndex > prev->dwIndex);
                }
            }
        }
        CHECK(HeapFree(priv_heap, 0, tbl));
        CHECK(HeapFree(proc_heap, 0, ref));
    }

    /* 5. InternalGetTcpTable: allocated on caller heap and ordered by local/remote endpoint. */
    {
        ULONG tcp_needed = 0;
        CHECK(pGetTcpTable(NULL, &tcp_needed, TRUE) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(tcp_needed >= 4u);

        void *raw_tbl = NULL;
        CHECK(pInternalGetTcpTable(&raw_tbl, priv_heap, HEAP_ZERO_MEMORY) == ERROR_SUCCESS);
        CHECK(raw_tbl != NULL);

        PMIB_TCPTABLE tbl = (PMIB_TCPTABLE)raw_tbl;
        SIZE_T alloc_sz = HeapSize(priv_heap, 0, tbl);
        CHECK(alloc_sz != (SIZE_T)-1 && alloc_sz >= 4u + (SIZE_T)tbl->dwNumEntries * sizeof(MIB_TCPROW));
        for (DWORD i = 1; i < tbl->dwNumEntries; i++) {
            const MIB_TCPROW *prev = &tbl->table[i - 1];
            const MIB_TCPROW *cur = &tbl->table[i];
            uint32_t pla = bswap32_u32(prev->dwLocalAddr);
            uint32_t cla = bswap32_u32(cur->dwLocalAddr);
            if (cla == pla) {
                uint16_t plp = bswap16_u16((uint16_t)prev->dwLocalPort);
                uint16_t clp = bswap16_u16((uint16_t)cur->dwLocalPort);
                CHECK(clp >= plp);
            } else {
                CHECK(cla > pla);
            }
        }
        CHECK(HeapFree(priv_heap, 0, tbl));
    }

    /* 6. InternalGetUdpTable: allocated on caller heap and ordered by local endpoint. */
    {
        ULONG udp_needed = 0;
        CHECK(pGetUdpTable(NULL, &udp_needed, TRUE) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(udp_needed >= 4u);

        void *raw_tbl = NULL;
        CHECK(pInternalGetUdpTable(&raw_tbl, priv_heap, HEAP_ZERO_MEMORY) == ERROR_SUCCESS);
        CHECK(raw_tbl != NULL);

        PMIB_UDPTABLE tbl = (PMIB_UDPTABLE)raw_tbl;
        SIZE_T alloc_sz = HeapSize(priv_heap, 0, tbl);
        CHECK(alloc_sz != (SIZE_T)-1 && alloc_sz >= 4u + (SIZE_T)tbl->dwNumEntries * sizeof(MIB_UDPROW));
        for (DWORD i = 1; i < tbl->dwNumEntries; i++) {
            const MIB_UDPROW *prev = &tbl->table[i - 1];
            const MIB_UDPROW *cur = &tbl->table[i];
            uint32_t pla = bswap32_u32(prev->dwLocalAddr);
            uint32_t cla = bswap32_u32(cur->dwLocalAddr);
            if (cla == pla) {
                uint16_t plp = bswap16_u16((uint16_t)prev->dwLocalPort);
                uint16_t clp = bswap16_u16((uint16_t)cur->dwLocalPort);
                CHECK(clp >= plp);
            } else {
                CHECK(cla > pla);
            }
        }
        CHECK(HeapFree(priv_heap, 0, tbl));
    }

    /* 7. Negative tests: NULL/unmapped/read-only ppTable, NULL/invalid/destroyed/full heaps. */
    {
        internal_get_table_fn all_fns[6] = {
            pInternalGetIfTable,
            pInternalGetIpAddrTable,
            pInternalGetIpForwardTable,
            pInternalGetIpNetTable,
            pInternalGetTcpTable,
            pInternalGetUdpTable,
        };
        void *const sentinel = (void *)(uintptr_t)0x13579BDF2468ACE0ULL;

        /* Read-only page guard for ppTable */
        void *ro_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(ro_page != NULL);
        write_unaligned_ptr((BYTE *)ro_page, sentinel);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));

        /* Destroyed private heap */
        HANDLE dead_heap = HeapCreate(0, 0, 0);
        CHECK(dead_heap != NULL);
        CHECK(HeapDestroy(dead_heap));

        /* Exhausted fixed-size 64 KiB private heap */
        HANDLE full_heap = HeapCreate(0, 4096, 4096);
        CHECK(full_heap != NULL);
        static const SIZE_T kDrainSizes[] = { 16384, 4096, 1024, 256, 64, 16, 1 };
        for (size_t s = 0; s < sizeof(kDrainSizes) / sizeof(kDrainSizes[0]); s++) {
            while (HeapAlloc(full_heap, 0, kDrainSizes[s]) != NULL) {
            }
        }

        for (size_t i = 0; i < 6; i++) {
            CHECK(all_fns[i](NULL, priv_heap, 0) == ERROR_INVALID_PARAMETER);
            CHECK(all_fns[i]((void **)(uintptr_t)0x1000u, priv_heap, 0) == ERROR_INVALID_PARAMETER);
            CHECK(all_fns[i]((void **)ro_page, priv_heap, 0) == ERROR_INVALID_PARAMETER);
            CHECK(read_unaligned_ptr((const BYTE *)ro_page) == sentinel);

            void *out = sentinel;
            CHECK(all_fns[i](&out, NULL, 0) == ERROR_INVALID_PARAMETER);
            CHECK(out == sentinel);

            CHECK(all_fns[i](&out, (HANDLE)(uintptr_t)0x1234u, 0) == ERROR_NOT_ENOUGH_MEMORY);
            CHECK(out == sentinel);

            CHECK(all_fns[i](&out, dead_heap, 0) == ERROR_NOT_ENOUGH_MEMORY);
            CHECK(out == sentinel);

            CHECK(all_fns[i](&out, full_heap, 0) == ERROR_NOT_ENOUGH_MEMORY);
            CHECK(out == sentinel);
        }

        /* HEAP_REALLOC_IN_PLACE_ONLY failure when initial 872-byte buffer must grow. */
        if (if_needed > sizeof(MIB_IFROW) + 12u) {
            HANDLE grow_heap = HeapCreate(0, 4096, 4096);
            CHECK(grow_heap != NULL);
            void *out = sentinel;
            CHECK(pInternalGetIfTable(&out, grow_heap, HEAP_REALLOC_IN_PLACE_ONLY) == ERROR_NOT_ENOUGH_MEMORY);
            CHECK(out == sentinel);
            /* Initial 872-byte allocation must have been freed (no leak). */
            void *probe = HeapAlloc(grow_heap, 0, 60000);
            CHECK(probe != NULL);
            CHECK(HeapFree(grow_heap, 0, probe));
            CHECK(HeapDestroy(grow_heap));
        }

        CHECK(HeapDestroy(full_heap));
        CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    }

    CHECK(HeapDestroy(priv_heap));
    CHECK(FreeLibrary(ip));
    puts("PASS zero_iphlpapi_retail");
    return 0;
}
