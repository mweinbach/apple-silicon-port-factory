// Dynamic Win64 guest checks for Server 2003 / XP iphlpapi.dll route-mutation
// and route-notification exports (4 wired exports):
//   SetRouteWithRef
//   SetBlockRoutes
//   SetIpMultihopRouteEntryToStack
//   NotifyRouteChangeEx
// Strictly guest-local overlay checks with interoperating GetIpForwardTable
// and CancelIPChangeNotify; zero host network modifications and zero sockets.
#undef _WIN32_WINNT
#define _WIN32_WINNT 0x0A00
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <iphlpapi.h>
#undef _WIN32_WINNT
#undef WIN32_LEAN_AND_MEAN
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#ifndef ERROR_FILE_NOT_FOUND
#define ERROR_FILE_NOT_FOUND 2u
#endif
#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INSUFFICIENT_BUFFER
#define ERROR_INSUFFICIENT_BUFFER 122u
#endif
#ifndef ERROR_OPERATION_ABORTED
#define ERROR_OPERATION_ABORTED 995u
#endif
#ifndef ERROR_IO_INCOMPLETE
#define ERROR_IO_INCOMPLETE 996u
#endif
#ifndef ERROR_IO_PENDING
#define ERROR_IO_PENDING 997u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif
#ifndef MIB_IPPROTO_NETMGMT
#define MIB_IPPROTO_NETMGMT 3u
#endif
#ifndef MIB_IPROUTE_TYPE_INVALID
#define MIB_IPROUTE_TYPE_INVALID 2u
#endif
#ifndef MIB_IPROUTE_TYPE_DIRECT
#define MIB_IPROUTE_TYPE_DIRECT 3u
#endif
#ifndef MIB_IPROUTE_TYPE_INDIRECT
#define MIB_IPROUTE_TYPE_INDIRECT 4u
#endif
#ifndef IF_TYPE_SOFTWARE_LOOPBACK
#define IF_TYPE_SOFTWARE_LOOPBACK 24u
#endif

#define Z_STATUS_SUCCESS ((LONG)0x00000000)
#define Z_STATUS_INVALID_PARAMETER ((LONG)0xC000000Du)
#define Z_STATUS_PENDING ((ULONG_PTR)0x00000103u)
#define Z_STATUS_CANCELLED ((ULONG_PTR)0xC0000120u)

typedef struct TEST_IP_ROUTE_ENTRY {
    DWORD ire_dest;
    DWORD ire_index;
    DWORD ire_metric1;
    DWORD ire_metric2;
    DWORD ire_metric3;
    DWORD ire_metric4;
    DWORD ire_nexthop;
    DWORD ire_type;
    DWORD ire_proto;
    DWORD ire_age;
    DWORD ire_mask;
    DWORD ire_metric5;
    DWORD ire_context;
} TEST_IP_ROUTE_ENTRY;

typedef struct TEST_IP_ROUTE_NEXTHOP_ENTRY {
    DWORD ire_type;
    DWORD ire_nexthop;
    DWORD ire_index;
    DWORD ire_context;
} TEST_IP_ROUTE_NEXTHOP_ENTRY;

typedef struct TEST_IP_MULTIHOP_ROUTE_ENTRY {
    DWORD imre_numnexthops;
    DWORD imre_flags;
    TEST_IP_ROUTE_ENTRY imre_routeinfo;
    TEST_IP_ROUTE_NEXTHOP_ENTRY imre_morenexthops[1];
} TEST_IP_MULTIHOP_ROUTE_ENTRY;

typedef struct TEST_BLOCK_ROUTES_1 {
    DWORD count;
    TEST_IP_ROUTE_ENTRY entries[1];
} TEST_BLOCK_ROUTES_1;

typedef struct TEST_BLOCK_ROUTES_2 {
    DWORD count;
    TEST_IP_ROUTE_ENTRY entries[2];
} TEST_BLOCK_ROUTES_2;

_Static_assert(sizeof(OVERLAPPED) == 32, "OVERLAPPED size");
_Static_assert(sizeof(MIB_IFROW) == 0x35c, "MIB_IFROW size");
_Static_assert(sizeof(MIB_IPADDRROW) == 0x18, "MIB_IPADDRROW size");
_Static_assert(sizeof(MIB_IPFORWARDROW) == 0x38, "MIB_IPFORWARDROW size");
_Static_assert(sizeof(TEST_IP_ROUTE_ENTRY) == 52, "IPRouteEntry size");
_Static_assert(sizeof(TEST_IP_ROUTE_NEXTHOP_ENTRY) == 16, "IPRouteNextHopEntry size");
_Static_assert(sizeof(TEST_IP_MULTIHOP_ROUTE_ENTRY) == 76, "IPMultihopRouteEntry size");
_Static_assert(offsetof(TEST_IP_MULTIHOP_ROUTE_ENTRY, imre_routeinfo) == 8, "multihop routeinfo offset");
_Static_assert(offsetof(TEST_IP_MULTIHOP_ROUTE_ENTRY, imre_morenexthops) == 60, "multihop morenexthops offset");
_Static_assert(sizeof(TEST_BLOCK_ROUTES_1) == 56, "BlockRoutes(1) size");
_Static_assert(sizeof(TEST_BLOCK_ROUTES_2) == 108, "BlockRoutes(2) size");

typedef BOOL (WINAPI *check_token_membership_fn)(HANDLE, PSID, PBOOL);
typedef DWORD (WINAPI *get_table_pub_fn)(void *, PULONG, BOOL);
typedef DWORD (WINAPI *set_route_with_ref_fn)(const void *);
typedef DWORD (WINAPI *set_block_routes_fn)(const void *, ULONG *, LONG *);
typedef DWORD (WINAPI *set_multihop_fn)(const void *);
typedef DWORD (WINAPI *notify_route_change_ex_fn)(HANDLE *, LPOVERLAPPED, BOOL);
typedef BOOL (WINAPI *cancel_ip_change_notify_fn)(LPOVERLAPPED);

#define BIND(mod, type, var, sym) \
    type var = (type)(void *)GetProcAddress(mod, #sym); \
    CHECK(var != NULL)

static uint32_t read_u32(const BYTE *src) {
    uint32_t v = 0;
    memcpy(&v, src, sizeof(v));
    return v;
}

static DWORD ipv4_be(BYTE a, BYTE b, BYTE c, BYTE d) {
    BYTE octets[4] = { a, b, c, d };
    DWORD v = 0;
    memcpy(&v, octets, sizeof(v));
    return v;
}

static TEST_IP_ROUTE_ENTRY make_route_entry(
    DWORD dest,
    DWORD mask,
    DWORD nexthop,
    DWORD if_index,
    DWORD type,
    DWORD proto,
    DWORD metric1
) {
    TEST_IP_ROUTE_ENTRY e;
    memset(&e, 0, sizeof(e));
    e.ire_dest = dest;
    e.ire_index = if_index;
    e.ire_metric1 = metric1;
    e.ire_metric2 = 0xFFFFFFFFu;
    e.ire_metric3 = 0xFFFFFFFFu;
    e.ire_metric4 = 0xFFFFFFFFu;
    e.ire_nexthop = nexthop;
    e.ire_type = type;
    e.ire_proto = proto;
    e.ire_age = 0u;
    e.ire_mask = mask;
    e.ire_metric5 = 0xFFFFFFFFu;
    e.ire_context = 0u;
    return e;
}

static TEST_IP_MULTIHOP_ROUTE_ENTRY make_multihop_1(const TEST_IP_ROUTE_ENTRY *route) {
    TEST_IP_MULTIHOP_ROUTE_ENTRY mh;
    memset(&mh, 0, sizeof(mh));
    mh.imre_numnexthops = 1u;
    mh.imre_flags = 0u;
    mh.imre_routeinfo = *route;
    return mh;
}

static BOOL find_forward_row(
    HANDLE heap,
    get_table_pub_fn pGetIpForwardTable,
    DWORD dest,
    DWORD mask,
    DWORD nexthop,
    DWORD if_index,
    MIB_IPFORWARDROW *out_row
) {
    ULONG needed = 0;
    DWORD probe = pGetIpForwardTable(NULL, &needed, TRUE);
    if (probe != ERROR_INSUFFICIENT_BUFFER && probe != ERROR_SUCCESS) {
        return FALSE;
    }
    ULONG cap = (needed >= 4u ? needed : 4u) + 8u * (ULONG)sizeof(MIB_IPFORWARDROW);
    BYTE *buf = (BYTE *)HeapAlloc(heap, HEAP_ZERO_MEMORY, cap);
    if (!buf) {
        return FALSE;
    }
    DWORD rc = pGetIpForwardTable(buf, &cap, TRUE);
    if (rc == ERROR_INSUFFICIENT_BUFFER) {
        HeapFree(heap, 0, buf);
        cap += 16u * (ULONG)sizeof(MIB_IPFORWARDROW);
        buf = (BYTE *)HeapAlloc(heap, HEAP_ZERO_MEMORY, cap);
        if (!buf) {
            return FALSE;
        }
        rc = pGetIpForwardTable(buf, &cap, TRUE);
    }
    BOOL found = FALSE;
    if (rc == ERROR_SUCCESS) {
        DWORD cnt = read_u32(buf);
        for (DWORD i = 0; i < cnt; i++) {
            MIB_IPFORWARDROW r;
            memcpy(&r, buf + 4u + (size_t)i * sizeof(MIB_IPFORWARDROW), sizeof(r));
            if (r.dwForwardDest == dest
                && r.dwForwardMask == mask
                && r.dwForwardNextHop == nexthop
                && r.dwForwardIfIndex == if_index) {
                if (out_row) {
                    *out_row = r;
                }
                found = TRUE;
                break;
            }
        }
    }
    HeapFree(heap, 0, buf);
    return found;
}

static BOOL pick_target_nic(
    HANDLE heap,
    get_table_pub_fn pGetIfTable,
    get_table_pub_fn pGetIpAddrTable,
    DWORD *out_target_idx
) {
    ULONG if_sz = 0;
    if (pGetIfTable(NULL, &if_sz, TRUE) != ERROR_INSUFFICIENT_BUFFER || if_sz < 4u + sizeof(MIB_IFROW)) {
        return FALSE;
    }
    PMIB_IFTABLE if_tbl = (PMIB_IFTABLE)HeapAlloc(heap, HEAP_ZERO_MEMORY, if_sz);
    if (!if_tbl) {
        return FALSE;
    }
    if (pGetIfTable(if_tbl, &if_sz, TRUE) != ERROR_SUCCESS || if_tbl->dwNumEntries < 1u) {
        HeapFree(heap, 0, if_tbl);
        return FALSE;
    }

    DWORD lo_idx = 0;
    DWORD first_non_lo = 0;
    for (DWORD i = 0; i < if_tbl->dwNumEntries; i++) {
        if (if_tbl->table[i].dwType == IF_TYPE_SOFTWARE_LOOPBACK) {
            if (lo_idx == 0u) {
                lo_idx = if_tbl->table[i].dwIndex;
            }
        } else if (first_non_lo == 0u) {
            first_non_lo = if_tbl->table[i].dwIndex;
        }
    }

    /* Prefer an existing non-loopback NIC that carries a non-loopback IPv4 address. */
    DWORD ipv4_non_lo = 0;
    ULONG addr_sz = 0;
    if (pGetIpAddrTable(NULL, &addr_sz, FALSE) == ERROR_INSUFFICIENT_BUFFER && addr_sz >= 4u) {
        BYTE *addr_buf = (BYTE *)HeapAlloc(heap, HEAP_ZERO_MEMORY, addr_sz + 4u * sizeof(MIB_IPADDRROW));
        if (addr_buf) {
            ULONG addr_cap = addr_sz + 4u * (ULONG)sizeof(MIB_IPADDRROW);
            if (pGetIpAddrTable(addr_buf, &addr_cap, FALSE) == ERROR_SUCCESS) {
                DWORD acnt = read_u32(addr_buf);
                for (DWORD i = 0; i < acnt; i++) {
                    MIB_IPADDRROW ar;
                    memcpy(&ar, addr_buf + 4u + (size_t)i * sizeof(MIB_IPADDRROW), sizeof(ar));
                    BYTE first_octet = (BYTE)(ar.dwAddr & 0xFFu);
                    if (ar.dwIndex == 0u || ar.dwIndex == lo_idx) {
                        continue;
                    }
                    if (first_octet == 0u || first_octet == 127u || first_octet >= 224u) {
                        continue;
                    }
                    for (DWORD j = 0; j < if_tbl->dwNumEntries; j++) {
                        if (if_tbl->table[j].dwIndex == ar.dwIndex
                            && if_tbl->table[j].dwType != IF_TYPE_SOFTWARE_LOOPBACK) {
                            ipv4_non_lo = ar.dwIndex;
                            break;
                        }
                    }
                    if (ipv4_non_lo != 0u) {
                        break;
                    }
                }
            }
            HeapFree(heap, 0, addr_buf);
        }
    }

    HeapFree(heap, 0, if_tbl);
    if (lo_idx == 0u) {
        return FALSE;
    }
    *out_target_idx = (ipv4_non_lo != 0u) ? ipv4_non_lo : ((first_non_lo != 0u) ? first_non_lo : lo_idx);
    return *out_target_idx != 0u;
}

static BOOL arm_notify(
    notify_route_change_ex_fn pNotifyRouteChangeEx,
    HANDLE *out_handle,
    OVERLAPPED *ov,
    HANDLE ev,
    BOOL subset
) {
    memset(ov, 0, sizeof(*ov));
    ov->hEvent = ev;
    *out_handle = NULL;
    SetLastError(0u);
    if (pNotifyRouteChangeEx(out_handle, ov, subset) != ERROR_IO_PENDING) {
        return FALSE;
    }
    if (GetLastError() != ERROR_IO_PENDING) {
        return FALSE;
    }
    if (*out_handle == NULL || *out_handle == INVALID_HANDLE_VALUE) {
        return FALSE;
    }
    if (ov->Internal != Z_STATUS_PENDING) {
        return FALSE;
    }
    if (WaitForSingleObject(ev, 0u) != WAIT_TIMEOUT) {
        return FALSE;
    }
    DWORD bytes = 0xDEADBEEFu;
    if (GetOverlappedResult(*out_handle, ov, &bytes, FALSE) || GetLastError() != ERROR_IO_INCOMPLETE) {
        return FALSE;
    }
    return TRUE;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE ip = LoadLibraryW(L"iphlpapi.dll");
    CHECK(k32 != NULL && adv != NULL && ip != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(adv) && is_port_builtin(ip));

    BIND(adv, check_token_membership_fn, pCheckTokenMembership, CheckTokenMembership);

    /* Bind target route-mutation and route-notification exports. */
    BIND(ip, set_route_with_ref_fn, pSetRouteWithRef, SetRouteWithRef);
    BIND(ip, set_block_routes_fn, pSetBlockRoutes, SetBlockRoutes);
    BIND(ip, set_multihop_fn, pSetIpMultihopRouteEntryToStack, SetIpMultihopRouteEntryToStack);
    BIND(ip, notify_route_change_ex_fn, pNotifyRouteChangeEx, NotifyRouteChangeEx);
    BIND(ip, cancel_ip_change_notify_fn, pCancelIPChangeNotify, CancelIPChangeNotify);

    /* Bind interoperating readers. */
    BIND(ip, get_table_pub_fn, pGetIfTable, GetIfTable);
    BIND(ip, get_table_pub_fn, pGetIpAddrTable, GetIpAddrTable);
    BIND(ip, get_table_pub_fn, pGetIpForwardTable, GetIpForwardTable);

    /* Query BUILTIN\Administrators membership (same check as admin::can_write). */
    BYTE admins_sid[16] = {
        1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 2, 0, 0
    };
    BOOL is_admin = FALSE;
    CHECK(pCheckTokenMembership(NULL, (PSID)(void *)admins_sid, &is_admin));

    HANDLE heap = GetProcessHeap();
    CHECK(heap != NULL);

    /* Three-page guard allocation (16 KiB Apple Silicon pages):
     *   page 0: PAGE_READWRITE
     *   page 1: PAGE_NOACCESS (boundary = guard_pages + 0x4000)
     *   page 2: PAGE_READONLY (ro_page = guard_pages + 0x8000) */
    BYTE *guard_pages = (BYTE *)VirtualAlloc(NULL, 0xC000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pages != NULL);
    BYTE *boundary = guard_pages + 0x4000;
    BYTE *ro_page = guard_pages + 0x8000;
    ULONG ro_init = 8u;
    memcpy(ro_page, &ro_init, sizeof(ro_init));
    DWORD old_prot = 0;
    CHECK(VirtualProtect(boundary, 0x4000, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro_page, 0x4000, PAGE_READONLY, &old_prot));

    DWORD target_idx = 0;
    CHECK(pick_target_nic(heap, pGetIfTable, pGetIpAddrTable, &target_idx));

    /* RFC 5737 TEST-NET-2 non-loopback destinations (subnet prefixes, not /32 host routes)
     * and non-loopback next hops on the selected existing NIC. */
    const DWORD mask_26 = ipv4_be(255, 255, 255, 192);
    const DWORD mask_28 = ipv4_be(255, 255, 255, 240);

    const DWORD ref_dest = ipv4_be(198, 51, 100, 64);
    const DWORD ref_hop  = ipv4_be(198, 51, 100, 1);

    const DWORD blk_dest = ipv4_be(198, 51, 100, 128);
    const DWORD blk_hop  = ipv4_be(198, 51, 100, 2);

    const DWORD mh_dest  = ipv4_be(198, 51, 100, 192);
    const DWORD mh_hop   = ipv4_be(198, 51, 100, 3);

    const DWORD ntf_std_dest = ipv4_be(198, 51, 100, 16);
    const DWORD ntf_std_hop  = ipv4_be(198, 51, 100, 4);

    const DWORD ntf_mh_dest  = ipv4_be(198, 51, 100, 32);
    const DWORD ntf_mh_hop   = ipv4_be(198, 51, 100, 5);

    BOOL can_mutate = FALSE;

    /* -----------------------------------------------------------------------
     * 1. SetRouteWithRef (52-byte IPRouteEntry)
     * ----------------------------------------------------------------------- */
    {
        CHECK(pSetRouteWithRef(NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pSetRouteWithRef((const void *)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);
        CHECK(pSetRouteWithRef(boundary - 16) == ERROR_INVALID_PARAMETER);

        BYTE raw[sizeof(TEST_IP_ROUTE_ENTRY) + 2u];
        memset(raw, 0x5A, sizeof(raw));

        /* Invalid fields rejected before ACL. */
        TEST_IP_ROUTE_ENTRY bad = make_route_entry(
            ref_dest, 0xFF00FF00u, ref_hop, target_idx, MIB_IPROUTE_TYPE_INDIRECT, MIB_IPPROTO_NETMGMT, 240u);
        memcpy(raw + 1u, &bad, sizeof(bad));
        CHECK(pSetRouteWithRef(raw + 1u) == ERROR_INVALID_PARAMETER);

        bad = make_route_entry(
            ref_dest, mask_26, ref_hop, target_idx, 9u, MIB_IPPROTO_NETMGMT, 240u);
        memcpy(raw + 1u, &bad, sizeof(bad));
        CHECK(pSetRouteWithRef(raw + 1u) == ERROR_INVALID_PARAMETER);

        bad = make_route_entry(
            ipv4_be(127, 0, 0, 0), ipv4_be(255, 0, 0, 0), ref_hop, target_idx,
            MIB_IPROUTE_TYPE_INDIRECT, MIB_IPPROTO_NETMGMT, 240u);
        memcpy(raw + 1u, &bad, sizeof(bad));
        CHECK(pSetRouteWithRef(raw + 1u) == ERROR_INVALID_PARAMETER);

        bad = make_route_entry(
            ipv4_be(224, 0, 0, 0), ipv4_be(255, 255, 255, 0), ref_hop, target_idx,
            MIB_IPROUTE_TYPE_INDIRECT, MIB_IPPROTO_NETMGMT, 240u);
        memcpy(raw + 1u, &bad, sizeof(bad));
        CHECK(pSetRouteWithRef(raw + 1u) == ERROR_INVALID_PARAMETER);

        bad = make_route_entry(
            ref_dest, mask_26, ref_hop, 0x00FFFFFEu,
            MIB_IPROUTE_TYPE_INDIRECT, MIB_IPPROTO_NETMGMT, 240u);
        memcpy(raw + 1u, &bad, sizeof(bad));
        DWORD bad_idx_rc = pSetRouteWithRef(raw + 1u);
        CHECK(bad_idx_rc == ERROR_FILE_NOT_FOUND || bad_idx_rc == ERROR_INVALID_PARAMETER);
        CHECK(raw[0] == 0x5Au && raw[sizeof(TEST_IP_ROUTE_ENTRY) + 1u] == 0x5Au);

        /* Refadd twice then delete twice, observing GetIpForwardTable each step. */
        CHECK(!find_forward_row(heap, pGetIpForwardTable, ref_dest, mask_26, ref_hop, target_idx, NULL));

        TEST_IP_ROUTE_ENTRY add_ent = make_route_entry(
            ref_dest, mask_26, ref_hop, target_idx,
            MIB_IPROUTE_TYPE_INDIRECT, MIB_IPPROTO_NETMGMT, 240u);
        memcpy(raw + 1u, &add_ent, sizeof(add_ent));

        DWORD ref_rc = pSetRouteWithRef(raw + 1u);
        if (is_admin) {
            CHECK(ref_rc == ERROR_SUCCESS);
        } else {
            CHECK(ref_rc == ERROR_SUCCESS || ref_rc == ERROR_ACCESS_DENIED);
        }
        CHECK(raw[0] == 0x5Au && raw[sizeof(TEST_IP_ROUTE_ENTRY) + 1u] == 0x5Au);

        if (ref_rc == ERROR_SUCCESS) {
            can_mutate = TRUE;
            MIB_IPFORWARDROW seen;
            memset(&seen, 0, sizeof(seen));
            CHECK(find_forward_row(heap, pGetIpForwardTable, ref_dest, mask_26, ref_hop, target_idx, &seen));
            CHECK(seen.dwForwardMetric1 == 240u
                  && seen.dwForwardType == MIB_IPROUTE_TYPE_INDIRECT
                  && seen.dwForwardProto == MIB_IPPROTO_NETMGMT);

            /* Second refadd increments refcount to 2; route remains visible. */
            CHECK(pSetRouteWithRef(raw + 1u) == ERROR_SUCCESS);
            memset(&seen, 0, sizeof(seen));
            CHECK(find_forward_row(heap, pGetIpForwardTable, ref_dest, mask_26, ref_hop, target_idx, &seen));
            CHECK(seen.dwForwardMetric1 == 240u);

            /* First delete decrements refcount 2 -> 1; route stays visible. */
            TEST_IP_ROUTE_ENTRY del_ent = make_route_entry(
                ref_dest, mask_26, ref_hop, target_idx,
                MIB_IPROUTE_TYPE_INVALID, MIB_IPPROTO_NETMGMT, 0u);
            memcpy(raw + 1u, &del_ent, sizeof(del_ent));
            CHECK(pSetRouteWithRef(raw + 1u) == ERROR_SUCCESS);
            memset(&seen, 0, sizeof(seen));
            CHECK(find_forward_row(heap, pGetIpForwardTable, ref_dest, mask_26, ref_hop, target_idx, &seen));
            CHECK(seen.dwForwardMetric1 == 240u);

            /* Second delete drops refcount 1 -> 0; route disappears. */
            CHECK(pSetRouteWithRef(raw + 1u) == ERROR_SUCCESS);
            CHECK(!find_forward_row(heap, pGetIpForwardTable, ref_dest, mask_26, ref_hop, target_idx, NULL));

            /* Third delete on absent route fails. */
            DWORD del3_rc = pSetRouteWithRef(raw + 1u);
            CHECK(del3_rc == ERROR_NOT_FOUND || del3_rc == ERROR_INVALID_PARAMETER);
            CHECK(raw[0] == 0x5Au && raw[sizeof(TEST_IP_ROUTE_ENTRY) + 1u] == 0x5Au);
        } else {
            CHECK(!find_forward_row(heap, pGetIpForwardTable, ref_dest, mask_26, ref_hop, target_idx, NULL));
        }
    }

    /* -----------------------------------------------------------------------
     * 2. SetBlockRoutes (DWORD N + N * 52B entries, short output 122, mixed)
     * ----------------------------------------------------------------------- */
    {
        TEST_BLOCK_ROUTES_2 blk;
        memset(&blk, 0, sizeof(blk));
        blk.count = 2u;
        blk.entries[0] = make_route_entry(
            blk_dest, mask_26, blk_hop, target_idx,
            MIB_IPROUTE_TYPE_INDIRECT, MIB_IPPROTO_NETMGMT, 250u);
        blk.entries[1] = make_route_entry(
            blk_dest, mask_26, blk_hop, target_idx,
            9u, MIB_IPPROTO_NETMGMT, 250u); /* invalid type */

        BYTE blk_raw[sizeof(TEST_BLOCK_ROUTES_2) + 2u];
        memset(blk_raw, 0x6B, sizeof(blk_raw));
        memcpy(blk_raw + 1u, &blk, sizeof(blk));

        ULONG tmp_len = 8u;
        LONG tmp_st[2] = { 0x11111111, 0x22222222 };

        /* Short/invalid input pointers and counts rejected before ACL. */
        CHECK(pSetBlockRoutes(NULL, &tmp_len, tmp_st) == ERROR_INVALID_PARAMETER);
        CHECK(pSetBlockRoutes(blk_raw + 1u, NULL, tmp_st) == ERROR_INVALID_PARAMETER);
        CHECK(pSetBlockRoutes((const void *)(uintptr_t)0x1000u, &tmp_len, tmp_st) == ERROR_INVALID_PARAMETER);
        CHECK(pSetBlockRoutes(blk_raw + 1u, (ULONG *)(uintptr_t)0x1000u, tmp_st) == ERROR_INVALID_PARAMETER);
        CHECK(pSetBlockRoutes(boundary - 16, &tmp_len, tmp_st) == ERROR_INVALID_PARAMETER);
        CHECK(pSetBlockRoutes(blk_raw + 1u, (ULONG *)(void *)ro_page, tmp_st) == ERROR_NOACCESS);

        TEST_BLOCK_ROUTES_1 zero_blk;
        memset(&zero_blk, 0, sizeof(zero_blk));
        zero_blk.count = 0u;
        CHECK(pSetBlockRoutes(&zero_blk, &tmp_len, tmp_st) == ERROR_INVALID_PARAMETER);

        zero_blk.count = 1025u;
        CHECK(pSetBlockRoutes(&zero_blk, &tmp_len, tmp_st) == ERROR_INVALID_PARAMETER);

        /* Declared count=2 truncated across guard boundary (only header + 1 entry readable). */
        memcpy(boundary - 60, &blk, 60u);
        CHECK(pSetBlockRoutes(boundary - 60, &tmp_len, tmp_st) == ERROR_INVALID_PARAMETER);

        CHECK(!find_forward_row(heap, pGetIpForwardTable, blk_dest, mask_26, blk_hop, target_idx, NULL));

        /* Short output buffer -> code 122 (ERROR_INSUFFICIENT_BUFFER) with required byteLen=8. */
        ULONG short_len = 4u;
        LONG st_probe[2] = { 0x11111111, 0x22222222 };
        DWORD short_rc = pSetBlockRoutes(blk_raw + 1u, &short_len, st_probe);
        if (is_admin || can_mutate) {
            CHECK(short_rc == ERROR_INSUFFICIENT_BUFFER);
        } else {
            CHECK(short_rc == ERROR_INSUFFICIENT_BUFFER || short_rc == ERROR_ACCESS_DENIED);
        }
        CHECK(st_probe[0] == 0x11111111 && st_probe[1] == 0x22222222);
        CHECK(!find_forward_row(heap, pGetIpForwardTable, blk_dest, mask_26, blk_hop, target_idx, NULL));

        if (short_rc == ERROR_INSUFFICIENT_BUFFER) {
            CHECK(short_len == 8u);

            /* Invalid / overlapping / truncated status output buffers fail without committing. */
            ULONG good_len = 8u;
            CHECK(pSetBlockRoutes(blk_raw + 1u, &good_len, NULL) == ERROR_INVALID_PARAMETER);

            ULONG overlap_buf[4] = { 8u, 0u, 0u, 0u };
            CHECK(pSetBlockRoutes(blk_raw + 1u, &overlap_buf[0], (LONG *)&overlap_buf[0]) ==
                  ERROR_INVALID_PARAMETER);

            good_len = 8u;
            CHECK(pSetBlockRoutes(blk_raw + 1u, &good_len, (LONG *)(void *)(boundary - 4)) ==
                  ERROR_NOACCESS);
            CHECK(!find_forward_row(heap, pGetIpForwardTable, blk_dest, mask_26, blk_hop, target_idx, NULL));

            /* Mixed positive (entry 0) + invalid (entry 1) with unaligned outputs & sentinels. */
            BYTE len_raw[sizeof(ULONG) + 2u];
            BYTE st_raw[2u * sizeof(LONG) + 2u];
            memset(len_raw, 0xA5, sizeof(len_raw));
            memset(st_raw, 0x3C, sizeof(st_raw));
            ULONG cap_in = 16u;
            memcpy(len_raw + 1u, &cap_in, sizeof(cap_in));

            CHECK(pSetBlockRoutes(blk_raw + 1u, (ULONG *)(void *)(len_raw + 1u), (LONG *)(void *)(st_raw + 1u)) ==
                  ERROR_SUCCESS);
            CHECK(blk_raw[0] == 0x6Bu && blk_raw[sizeof(TEST_BLOCK_ROUTES_2) + 1u] == 0x6Bu);
            CHECK(len_raw[0] == 0xA5u && len_raw[sizeof(ULONG) + 1u] == 0xA5u);
            CHECK(st_raw[0] == 0x3Cu && st_raw[2u * sizeof(LONG) + 1u] == 0x3Cu);

            ULONG written_len = 0u;
            LONG got_st[2] = { 0, 0 };
            memcpy(&written_len, len_raw + 1u, sizeof(written_len));
            memcpy(got_st, st_raw + 1u, sizeof(got_st));
            CHECK(written_len == 8u);
            CHECK(got_st[0] == Z_STATUS_SUCCESS);
            CHECK(got_st[1] == Z_STATUS_INVALID_PARAMETER);

            MIB_IPFORWARDROW seen;
            memset(&seen, 0, sizeof(seen));
            CHECK(find_forward_row(heap, pGetIpForwardTable, blk_dest, mask_26, blk_hop, target_idx, &seen));
            CHECK(seen.dwForwardMetric1 == 250u && seen.dwForwardType == MIB_IPROUTE_TYPE_INDIRECT);

            /* Cleanup via block delete + duplicate delete in same batch. */
            TEST_BLOCK_ROUTES_2 del_blk;
            memset(&del_blk, 0, sizeof(del_blk));
            del_blk.count = 2u;
            del_blk.entries[0] = make_route_entry(
                blk_dest, mask_26, blk_hop, target_idx,
                MIB_IPROUTE_TYPE_INVALID, MIB_IPPROTO_NETMGMT, 0u);
            del_blk.entries[1] = del_blk.entries[0];
            ULONG del_len = 8u;
            LONG del_st[2] = { 1, 1 };
            CHECK(pSetBlockRoutes(&del_blk, &del_len, del_st) == ERROR_SUCCESS);
            CHECK(del_len == 8u && del_st[0] == Z_STATUS_SUCCESS && del_st[1] == Z_STATUS_INVALID_PARAMETER);
            CHECK(!find_forward_row(heap, pGetIpForwardTable, blk_dest, mask_26, blk_hop, target_idx, NULL));
        } else {
            CHECK(short_len == 4u);
            ULONG full_len = 8u;
            CHECK(pSetBlockRoutes(blk_raw + 1u, &full_len, st_probe) == ERROR_ACCESS_DENIED);
        }
    }

    /* -----------------------------------------------------------------------
     * 3. SetIpMultihopRouteEntryToStack (76-byte {1, 0, 52B route, 16B zero})
     * ----------------------------------------------------------------------- */
    {
        CHECK(pSetIpMultihopRouteEntryToStack(NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pSetIpMultihopRouteEntryToStack((const void *)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);
        CHECK(pSetIpMultihopRouteEntryToStack(boundary - 60) == ERROR_INVALID_PARAMETER);

        TEST_IP_ROUTE_ENTRY mh_route = make_route_entry(
            mh_dest, mask_26, mh_hop, target_idx,
            MIB_IPROUTE_TYPE_INDIRECT, MIB_IPPROTO_NETMGMT, 265u);
        TEST_IP_MULTIHOP_ROUTE_ENTRY bad_mh = make_multihop_1(&mh_route);

        /* Invalid header fields rejected before ACL. */
        bad_mh.imre_numnexthops = 0u;
        CHECK(pSetIpMultihopRouteEntryToStack(&bad_mh) == ERROR_INVALID_PARAMETER);

        bad_mh.imre_routeinfo.ire_type = MIB_IPROUTE_TYPE_INVALID;
        CHECK(pSetIpMultihopRouteEntryToStack(&bad_mh) == ERROR_NOT_SUPPORTED);

        bad_mh = make_multihop_1(&mh_route);
        bad_mh.imre_numnexthops = 65u;
        CHECK(pSetIpMultihopRouteEntryToStack(&bad_mh) == ERROR_INVALID_PARAMETER);

        bad_mh = make_multihop_1(&mh_route);
        bad_mh.imre_flags = 1u;
        CHECK(pSetIpMultihopRouteEntryToStack(&bad_mh) == ERROR_NOT_SUPPORTED);

        bad_mh.imre_flags = 2u;
        CHECK(pSetIpMultihopRouteEntryToStack(&bad_mh) == ERROR_INVALID_PARAMETER);

        /* Invalid inner route fields rejected before ACL. */
        TEST_IP_ROUTE_ENTRY bad_inner = make_route_entry(
            ipv4_be(127, 0, 0, 0), ipv4_be(255, 0, 0, 0), mh_hop, target_idx,
            MIB_IPROUTE_TYPE_INDIRECT, MIB_IPPROTO_NETMGMT, 265u);
        bad_mh = make_multihop_1(&bad_inner);
        CHECK(pSetIpMultihopRouteEntryToStack(&bad_mh) == ERROR_INVALID_PARAMETER);

        bad_inner = make_route_entry(
            ipv4_be(224, 0, 0, 0), ipv4_be(255, 255, 255, 0), mh_hop, target_idx,
            MIB_IPROUTE_TYPE_INDIRECT, MIB_IPPROTO_NETMGMT, 265u);
        bad_mh = make_multihop_1(&bad_inner);
        CHECK(pSetIpMultihopRouteEntryToStack(&bad_mh) == ERROR_INVALID_PARAMETER);

        bad_inner = make_route_entry(
            mh_dest, mask_26, mh_hop, 0x00FFFFFEu,
            MIB_IPROUTE_TYPE_INDIRECT, MIB_IPPROTO_NETMGMT, 265u);
        bad_mh = make_multihop_1(&bad_inner);
        CHECK(pSetIpMultihopRouteEntryToStack(&bad_mh) == ERROR_FILE_NOT_FOUND);

        /* Positive 76-byte {1, 0, 52B route, 16B zero} add, update, delete. */
        CHECK(!find_forward_row(heap, pGetIpForwardTable, mh_dest, mask_26, mh_hop, target_idx, NULL));

        TEST_IP_MULTIHOP_ROUTE_ENTRY good_mh = make_multihop_1(&mh_route);
        BYTE mh_raw[sizeof(TEST_IP_MULTIHOP_ROUTE_ENTRY) + 2u];
        memset(mh_raw, 0x7C, sizeof(mh_raw));
        memcpy(mh_raw + 1u, &good_mh, sizeof(good_mh));

        DWORD mh_rc = pSetIpMultihopRouteEntryToStack(mh_raw + 1u);
        if (is_admin || can_mutate) {
            CHECK(mh_rc == ERROR_SUCCESS);
        } else {
            CHECK(mh_rc == ERROR_SUCCESS || mh_rc == ERROR_ACCESS_DENIED);
        }
        CHECK(mh_raw[0] == 0x7Cu && mh_raw[sizeof(TEST_IP_MULTIHOP_ROUTE_ENTRY) + 1u] == 0x7Cu);

        if (mh_rc == ERROR_SUCCESS) {
            MIB_IPFORWARDROW seen;
            memset(&seen, 0, sizeof(seen));
            CHECK(find_forward_row(heap, pGetIpForwardTable, mh_dest, mask_26, mh_hop, target_idx, &seen));
            CHECK(seen.dwForwardMetric1 == 265u
                  && seen.dwForwardType == MIB_IPROUTE_TYPE_INDIRECT
                  && seen.dwForwardProto == MIB_IPPROTO_NETMGMT);

            /* Update metric via 76-byte multihop entry. */
            mh_route.ire_metric1 = 285u;
            good_mh = make_multihop_1(&mh_route);
            memcpy(mh_raw + 1u, &good_mh, sizeof(good_mh));
            CHECK(pSetIpMultihopRouteEntryToStack(mh_raw + 1u) == ERROR_SUCCESS);
            memset(&seen, 0, sizeof(seen));
            CHECK(find_forward_row(heap, pGetIpForwardTable, mh_dest, mask_26, mh_hop, target_idx, &seen));
            CHECK(seen.dwForwardMetric1 == 285u);

            /* Delete and idempotent second delete. */
            TEST_IP_ROUTE_ENTRY mh_del = make_route_entry(
                mh_dest, mask_26, mh_hop, target_idx,
                MIB_IPROUTE_TYPE_INVALID, 0u, 0u);
            good_mh = make_multihop_1(&mh_del);
            memcpy(mh_raw + 1u, &good_mh, sizeof(good_mh));
            CHECK(pSetIpMultihopRouteEntryToStack(mh_raw + 1u) == ERROR_SUCCESS);
            CHECK(!find_forward_row(heap, pGetIpForwardTable, mh_dest, mask_26, mh_hop, target_idx, NULL));
            CHECK(pSetIpMultihopRouteEntryToStack(mh_raw + 1u) == ERROR_SUCCESS);
            CHECK(mh_raw[0] == 0x7Cu && mh_raw[sizeof(TEST_IP_MULTIHOP_ROUTE_ENTRY) + 1u] == 0x7Cu);
        } else {
            CHECK(!find_forward_row(heap, pGetIpForwardTable, mh_dest, mask_26, mh_hop, target_idx, NULL));
        }
    }

    /* -----------------------------------------------------------------------
     * 4. NotifyRouteChangeEx (997 arm, CancelIPChangeNotify, subset filtering)
     * ----------------------------------------------------------------------- */
    {
        /* Invalid async arguments (never pass NULL handle/ov synchronously). */
        HANDLE bad_h = NULL;
        OVERLAPPED bad_ov;
        memset(&bad_ov, 0, sizeof(bad_ov));
        bad_ov.hEvent = INVALID_HANDLE_VALUE;
        CHECK(pNotifyRouteChangeEx(&bad_h, &bad_ov, FALSE) == ERROR_INVALID_HANDLE);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);

        CHECK(pNotifyRouteChangeEx(&bad_h, (LPOVERLAPPED)(void *)(boundary - 16), FALSE) ==
              ERROR_INVALID_PARAMETER);
        memset(&bad_ov, 0, sizeof(bad_ov));
        CHECK(pNotifyRouteChangeEx((HANDLE *)(void *)(boundary - 4), &bad_ov, TRUE) ==
              ERROR_INVALID_PARAMETER);
        CHECK(pNotifyRouteChangeEx((HANDLE *)(void *)&bad_ov, &bad_ov, FALSE) ==
              ERROR_INVALID_PARAMETER);

        /* Arm (997) + duplicate-arm rejection + CancelIPChangeNotify for both subset modes. */
        for (int s = 0; s < 2; s++) {
            BOOL subset = (s != 0);
            HANDLE ev = CreateEventW(NULL, TRUE, TRUE, NULL);
            CHECK(ev != NULL);
            HANDLE dev = NULL;
            OVERLAPPED ov;
            CHECK(arm_notify(pNotifyRouteChangeEx, &dev, &ov, ev, subset));

            HANDLE dup_dev = NULL;
            CHECK(pNotifyRouteChangeEx(&dup_dev, &ov, subset) == ERROR_INVALID_PARAMETER);

            CHECK(pCancelIPChangeNotify(&ov) == TRUE);
            CHECK(WaitForSingleObject(ev, 0u) == WAIT_OBJECT_0);
            DWORD bytes = 0xCAFEBABEu;
            CHECK(!GetOverlappedResult(dev, &ov, &bytes, TRUE)
                  && GetLastError() == ERROR_OPERATION_ABORTED);
            CHECK(bytes == 0u && ov.Internal == Z_STATUS_CANCELLED);
            CHECK(!pCancelIPChangeNotify(&ov) && GetLastError() == ERROR_NOT_FOUND);
            CHECK(CloseHandle(ev));
        }

        /* Live mutation filtering when guest route writes are permitted. */
        if (can_mutate) {
            HANDLE ev_all = CreateEventW(NULL, TRUE, TRUE, NULL);
            HANDLE ev_sub = CreateEventW(NULL, TRUE, TRUE, NULL);
            CHECK(ev_all != NULL && ev_sub != NULL);

            HANDLE h_all = NULL;
            HANDLE h_sub = NULL;
            OVERLAPPED ov_all;
            OVERLAPPED ov_sub;

            /* 4a. Standard SetBlockRoutes mutation fires both subset=FALSE and subset=TRUE. */
            CHECK(arm_notify(pNotifyRouteChangeEx, &h_all, &ov_all, ev_all, FALSE));
            CHECK(arm_notify(pNotifyRouteChangeEx, &h_sub, &ov_sub, ev_sub, TRUE));

            TEST_BLOCK_ROUTES_1 std_blk;
            memset(&std_blk, 0, sizeof(std_blk));
            std_blk.count = 1u;
            std_blk.entries[0] = make_route_entry(
                ntf_std_dest, mask_28, ntf_std_hop, target_idx,
                MIB_IPROUTE_TYPE_INDIRECT, MIB_IPPROTO_NETMGMT, 245u);
            ULONG std_len = sizeof(LONG);
            LONG std_st = 1;
            CHECK(pSetBlockRoutes(&std_blk, &std_len, &std_st) == ERROR_SUCCESS);
            CHECK(std_len == sizeof(LONG) && std_st == Z_STATUS_SUCCESS);

            CHECK(WaitForSingleObject(ev_all, 5000u) == WAIT_OBJECT_0);
            CHECK(WaitForSingleObject(ev_sub, 5000u) == WAIT_OBJECT_0);
            DWORD bytes_all = 0x12345678u;
            DWORD bytes_sub = 0x12345678u;
            CHECK(GetOverlappedResult(h_all, &ov_all, &bytes_all, FALSE) && bytes_all == 0u);
            CHECK(ov_all.Internal == 0u);
            CHECK(GetOverlappedResult(h_sub, &ov_sub, &bytes_sub, FALSE) && bytes_sub == 0u);
            CHECK(ov_sub.Internal == 0u);

            /* 4b. Multihop mutation fires ONLY subset=FALSE; subset=TRUE stays pending. */
            CHECK(arm_notify(pNotifyRouteChangeEx, &h_all, &ov_all, ev_all, FALSE));
            CHECK(arm_notify(pNotifyRouteChangeEx, &h_sub, &ov_sub, ev_sub, TRUE));

            TEST_IP_ROUTE_ENTRY mh_ntf_route = make_route_entry(
                ntf_mh_dest, mask_28, ntf_mh_hop, target_idx,
                MIB_IPROUTE_TYPE_INDIRECT, MIB_IPPROTO_NETMGMT, 255u);
            TEST_IP_MULTIHOP_ROUTE_ENTRY mh_ntf = make_multihop_1(&mh_ntf_route);
            CHECK(pSetIpMultihopRouteEntryToStack(&mh_ntf) == ERROR_SUCCESS);

            CHECK(WaitForSingleObject(ev_all, 5000u) == WAIT_OBJECT_0);
            bytes_all = 0x12345678u;
            CHECK(GetOverlappedResult(h_all, &ov_all, &bytes_all, FALSE) && bytes_all == 0u);
            CHECK(ov_all.Internal == 0u);

            CHECK(WaitForSingleObject(ev_sub, 600u) == WAIT_TIMEOUT);
            bytes_sub = 0x12345678u;
            CHECK(!GetOverlappedResult(h_sub, &ov_sub, &bytes_sub, FALSE)
                  && GetLastError() == ERROR_IO_INCOMPLETE);
            CHECK(ov_sub.Internal == Z_STATUS_PENDING);

            /* 4c. Follow-up standard route update triggers the still-armed subset=TRUE watcher. */
            std_blk.entries[0].ire_metric1 = 270u;
            std_len = sizeof(LONG);
            std_st = 1;
            CHECK(pSetBlockRoutes(&std_blk, &std_len, &std_st) == ERROR_SUCCESS);
            CHECK(std_len == sizeof(LONG) && std_st == Z_STATUS_SUCCESS);

            CHECK(WaitForSingleObject(ev_sub, 5000u) == WAIT_OBJECT_0);
            bytes_sub = 0x12345678u;
            CHECK(GetOverlappedResult(h_sub, &ov_sub, &bytes_sub, FALSE) && bytes_sub == 0u);
            CHECK(ov_sub.Internal == 0u);

            /* Clean up both notification-test routes. */
            std_blk.entries[0].ire_type = MIB_IPROUTE_TYPE_INVALID;
            std_blk.entries[0].ire_metric1 = 0u;
            std_len = sizeof(LONG);
            std_st = 1;
            CHECK(pSetBlockRoutes(&std_blk, &std_len, &std_st) == ERROR_SUCCESS);
            CHECK(std_st == Z_STATUS_SUCCESS);
            CHECK(!find_forward_row(heap, pGetIpForwardTable, ntf_std_dest, mask_28, ntf_std_hop, target_idx, NULL));

            mh_ntf_route.ire_type = MIB_IPROUTE_TYPE_INVALID;
            mh_ntf_route.ire_proto = 0u;
            mh_ntf_route.ire_metric1 = 0u;
            mh_ntf = make_multihop_1(&mh_ntf_route);
            CHECK(pSetIpMultihopRouteEntryToStack(&mh_ntf) == ERROR_SUCCESS);
            CHECK(!find_forward_row(heap, pGetIpForwardTable, ntf_mh_dest, mask_28, ntf_mh_hop, target_idx, NULL));

            CHECK(CloseHandle(ev_all));
            CHECK(CloseHandle(ev_sub));
        }
    }

    CHECK(VirtualFree(guard_pages, 0, MEM_RELEASE));
    CHECK(FreeLibrary(ip));
    CHECK(FreeLibrary(adv));
    puts("PASS zero_routes655");
    return 0;
}
