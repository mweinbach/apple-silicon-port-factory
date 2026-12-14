// Dynamic Win64 guest checks for verified historical Server 2003 SP2 / XP SP3
// iphlpapi.dll legacy Set*ToStack exports (6 wired exports):
//   SetIfEntryToStack        (2k3 ord 140 RVA 0x00f353 / XP ord 138 RVA 0x00e918)
//   SetIpForwardEntryToStack (2k3 ord 142 RVA 0x00f614 / XP ord 140 RVA 0x00eb5c)
//   SetIpNetEntryToStack     (2k3 ord 145 RVA 0x00ef2e / XP ord 143 RVA 0x00e4a8)
//   SetIpRouteEntryToStack   (2k3 ord 146 RVA 0x00f234 / XP ord 144 RVA 0x00e7ae)
//   SetIpStatsToStack        (2k3 ord 148 RVA 0x00eb5a / XP ord 146 RVA 0x00e0dc)
//   SetTcpEntryToStack       (2k3 ord 153 RVA 0x00e8d1 / XP ord 151 RVA 0x00ddc1)
// Strictly guest-local mutations with interoperating readers; zero host network
// modifications and zero external network connections.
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

#ifndef ERROR_INVALID_DATA
#define ERROR_INVALID_DATA 13u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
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
#ifndef MIB_IPNET_TYPE_INVALID
#define MIB_IPNET_TYPE_INVALID 2u
#endif
#ifndef MIB_IPNET_TYPE_DYNAMIC
#define MIB_IPNET_TYPE_DYNAMIC 3u
#endif
#ifndef MIB_IPNET_TYPE_STATIC
#define MIB_IPNET_TYPE_STATIC 4u
#endif
#ifndef MIB_TCP_STATE_DELETE_TCB
#define MIB_TCP_STATE_DELETE_TCB 12u
#endif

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

_Static_assert(sizeof(MIB_IFROW) == 0x35c, "MIB_IFROW size");
_Static_assert(offsetof(MIB_IFROW, dwIndex) == 0x200, "MIB_IFROW dwIndex");
_Static_assert(offsetof(MIB_IFROW, dwAdminStatus) == 0x21c, "MIB_IFROW dwAdminStatus");
_Static_assert(sizeof(MIB_IPFORWARDROW) == 0x38, "MIB_IPFORWARDROW size");
_Static_assert(sizeof(TEST_IP_ROUTE_ENTRY) == 0x34, "IPRouteEntry size");
_Static_assert(sizeof(MIB_IPNETROW) == 0x18, "MIB_IPNETROW size");
_Static_assert(sizeof(MIB_IPSTATS) == 0x5c, "MIB_IPSTATS size");
_Static_assert(sizeof(MIB_TCPROW) == 0x14, "MIB_TCPROW size");

typedef DWORD (WINAPI *set_if_entry_stack_fn)(const MIB_IFROW *, BOOL);
typedef DWORD (WINAPI *set_row_stack_fn)(const void *);
typedef DWORD (WINAPI *set_ip_net_stack_fn)(const MIB_IPNETROW *, BOOL);
typedef DWORD (WINAPI *get_if_entry_stack_fn)(PMIB_IFROW, DWORD, BOOL);
typedef DWORD (WINAPI *get_if_entry_pub_fn)(PMIB_IFROW);
typedef DWORD (WINAPI *get_table_pub_fn)(void *, PULONG, BOOL);
typedef DWORD (WINAPI *get_table_stack3_fn)(void *, DWORD, BOOL);
typedef DWORD (WINAPI *get_table_stack4_fn)(void *, DWORD, BOOL, BOOL);
typedef DWORD (WINAPI *get_stats_fn)(void *);
typedef DWORD (WINAPI *flush_ip_net_fn)(DWORD);
typedef DWORD (WINAPI *send_arp_fn)(IPAddr, IPAddr, PVOID, PULONG);

typedef int (WSAAPI *wsa_startup_fn)(WORD, LPWSADATA);
typedef int (WSAAPI *wsa_cleanup_fn)(void);
typedef SOCKET (WSAAPI *ws_socket_fn)(int, int, int);
typedef int (WSAAPI *ws_bind_fn)(SOCKET, const struct sockaddr *, int);
typedef int (WSAAPI *ws_listen_fn)(SOCKET, int);
typedef SOCKET (WSAAPI *ws_accept_fn)(SOCKET, struct sockaddr *, int *);
typedef int (WSAAPI *ws_connect_fn)(SOCKET, const struct sockaddr *, int);
typedef int (WSAAPI *ws_getsockname_fn)(SOCKET, struct sockaddr *, int *);
typedef int (WSAAPI *ws_closesocket_fn)(SOCKET);

#define BIND(mod, type, var, sym) \
    type var = (type)(void *)GetProcAddress(mod, #sym); \
    CHECK(var != NULL)

static uint32_t read_u32(const BYTE *src) {
    uint32_t v = 0;
    memcpy(&v, src, sizeof(v));
    return v;
}

static BOOL find_forward_metric(
    HANDLE heap,
    get_table_pub_fn pGetIpForwardTable,
    get_table_stack3_fn pGetIpForwardTableFromStack,
    DWORD dest,
    DWORD mask,
    DWORD if_index,
    DWORD *out_metric
) {
    ULONG needed = 0;
    (void)pGetIpForwardTable(NULL, &needed, TRUE);
    DWORD cap = (needed >= 4u ? needed : 4u) + 8u * (DWORD)sizeof(MIB_IPFORWARDROW);
    BYTE *buf = (BYTE *)HeapAlloc(heap, HEAP_ZERO_MEMORY, cap);
    if (!buf) {
        return FALSE;
    }
    BOOL found = FALSE;
    if (pGetIpForwardTableFromStack(buf, cap, TRUE) == ERROR_SUCCESS) {
        DWORD cnt = read_u32(buf);
        for (DWORD i = 0; i < cnt; i++) {
            MIB_IPFORWARDROW r;
            memcpy(&r, buf + 4u + (size_t)i * sizeof(MIB_IPFORWARDROW), sizeof(r));
            if (r.dwForwardDest == dest && r.dwForwardMask == mask && r.dwForwardIfIndex == if_index) {
                if (out_metric) {
                    *out_metric = r.dwForwardMetric1;
                }
                found = TRUE;
                break;
            }
        }
    }
    HeapFree(heap, 0, buf);
    return found;
}

static BOOL find_net_entry(
    HANDLE heap,
    get_table_pub_fn pGetIpNetTable,
    get_table_stack4_fn pGetIpNetTableFromStack,
    DWORD if_index,
    DWORD ip_addr,
    MIB_IPNETROW *out_row
) {
    ULONG needed = 0;
    (void)pGetIpNetTable(NULL, &needed, TRUE);
    DWORD cap = (needed >= 4u ? needed : 4u) + 8u * (DWORD)sizeof(MIB_IPNETROW);
    BYTE *buf = (BYTE *)HeapAlloc(heap, HEAP_ZERO_MEMORY, cap);
    if (!buf) {
        return FALSE;
    }
    BOOL found = FALSE;
    if (pGetIpNetTableFromStack(buf, cap, TRUE, TRUE) == ERROR_SUCCESS) {
        DWORD cnt = read_u32(buf);
        for (DWORD i = 0; i < cnt; i++) {
            MIB_IPNETROW r;
            memcpy(&r, buf + 4u + (size_t)i * sizeof(MIB_IPNETROW), sizeof(r));
            if (r.dwIndex == if_index && r.dwAddr == ip_addr) {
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

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ip = LoadLibraryW(L"iphlpapi.dll");
    HMODULE ws2 = LoadLibraryW(L"ws2_32.dll");
    CHECK(k32 != NULL && ip != NULL && ws2 != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(ip) && is_port_builtin(ws2));

    /* Bind all 6 verified historical Set*ToStack exports. */
    BIND(ip, set_if_entry_stack_fn, pSetIfEntryToStack, SetIfEntryToStack);
    BIND(ip, set_row_stack_fn, pSetIpForwardEntryToStack, SetIpForwardEntryToStack);
    BIND(ip, set_ip_net_stack_fn, pSetIpNetEntryToStack, SetIpNetEntryToStack);
    BIND(ip, set_row_stack_fn, pSetIpRouteEntryToStack, SetIpRouteEntryToStack);
    BIND(ip, set_row_stack_fn, pSetIpStatsToStack, SetIpStatsToStack);
    BIND(ip, set_row_stack_fn, pSetTcpEntryToStack, SetTcpEntryToStack);

    /* Bind interoperating readers & helpers. */
    BIND(ip, get_table_pub_fn, pGetIfTable, GetIfTable);
    BIND(ip, get_if_entry_pub_fn, pGetIfEntry, GetIfEntry);
    BIND(ip, get_if_entry_stack_fn, pGetIfEntryFromStack, GetIfEntryFromStack);
    BIND(ip, get_table_pub_fn, pGetIpForwardTable, GetIpForwardTable);
    BIND(ip, get_table_stack3_fn, pGetIpForwardTableFromStack, GetIpForwardTableFromStack);
    BIND(ip, get_table_pub_fn, pGetIpNetTable, GetIpNetTable);
    BIND(ip, get_table_stack4_fn, pGetIpNetTableFromStack, GetIpNetTableFromStack);
    BIND(ip, flush_ip_net_fn, pFlushIpNetFromStack, FlushIpNetTableFromStack);
    BIND(ip, send_arp_fn, pSendARP, SendARP);
    BIND(ip, get_stats_fn, pGetIpStatistics, GetIpStatistics);
    BIND(ip, get_stats_fn, pGetIpStatsFromStack, GetIpStatsFromStack);
    BIND(ip, get_table_pub_fn, pGetTcpTable, GetTcpTable);
    BIND(ip, get_table_stack3_fn, pGetTcpTableFromStack, GetTcpTableFromStack);

    BIND(ws2, wsa_startup_fn, pWSAStartup, WSAStartup);
    BIND(ws2, wsa_cleanup_fn, pWSACleanup, WSACleanup);
    BIND(ws2, ws_socket_fn, pSocket, socket);
    BIND(ws2, ws_bind_fn, pBind, bind);
    BIND(ws2, ws_listen_fn, pListen, listen);
    BIND(ws2, ws_accept_fn, pAccept, accept);
    BIND(ws2, ws_connect_fn, pConnect, connect);
    BIND(ws2, ws_getsockname_fn, pGetsockname, getsockname);
    BIND(ws2, ws_closesocket_fn, pClosesocket, closesocket);

    HANDLE heap = GetProcessHeap();
    CHECK(heap != NULL);

    /* Two-page guard allocation: page 0 RW, page 1 NOACCESS for truncated read checks. */
    BYTE *guard_pages = (BYTE *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pages != NULL);
    DWORD old_prot = 0;
    BYTE *boundary = guard_pages + 0x4000;
    CHECK(VirtualProtect(boundary, 0x4000, PAGE_NOACCESS, &old_prot));

    /* Discover loopback and an optional non-loopback interface via GetIfTable. */
    ULONG if_sz = 0;
    CHECK(pGetIfTable(NULL, &if_sz, TRUE) == ERROR_INSUFFICIENT_BUFFER && if_sz >= 4u + sizeof(MIB_IFROW));
    PMIB_IFTABLE if_tbl = (PMIB_IFTABLE)HeapAlloc(heap, HEAP_ZERO_MEMORY, if_sz);
    CHECK(if_tbl != NULL);
    CHECK(pGetIfTable(if_tbl, &if_sz, TRUE) == ERROR_SUCCESS && if_tbl->dwNumEntries >= 1u);

    DWORD lo_index = 0;
    DWORD nic_index = 0;
    DWORD nic_orig_admin = 0;
    for (DWORD i = 0; i < if_tbl->dwNumEntries; i++) {
        if (if_tbl->table[i].dwType == IF_TYPE_SOFTWARE_LOOPBACK && lo_index == 0) {
            lo_index = if_tbl->table[i].dwIndex;
        } else if (if_tbl->table[i].dwType != IF_TYPE_SOFTWARE_LOOPBACK && nic_index == 0) {
            nic_index = if_tbl->table[i].dwIndex;
            nic_orig_admin = if_tbl->table[i].dwAdminStatus;
        }
    }
    CHECK(lo_index != 0u);
    CHECK(HeapFree(heap, 0, if_tbl));

    /* 1. SetIfEntryToStack */
    {
        CHECK(pSetIfEntryToStack(NULL, FALSE) == ERROR_INVALID_PARAMETER);
        CHECK(pSetIfEntryToStack((const MIB_IFROW *)(uintptr_t)0x1000u, TRUE) == ERROR_INVALID_PARAMETER);
        CHECK(pSetIfEntryToStack((const MIB_IFROW *)(const void *)(boundary - 0x220), FALSE) ==
              ERROR_INVALID_PARAMETER);

        BYTE raw[sizeof(MIB_IFROW) + 2u];
        memset(raw, 0x5A, sizeof(raw));
        MIB_IFROW row;
        memset(&row, 0, sizeof(row));
        row.dwIndex = 0u;
        row.dwAdminStatus = 1u;
        memcpy(raw + 1u, &row, sizeof(row));
        CHECK(pSetIfEntryToStack((const MIB_IFROW *)(const void *)(raw + 1u), FALSE) == ERROR_INVALID_DATA);

        row.dwIndex = 0x00FFFFFEu;
        memcpy(raw + 1u, &row, sizeof(row));
        CHECK(pSetIfEntryToStack((const MIB_IFROW *)(const void *)(raw + 1u), TRUE) == ERROR_INVALID_DATA);

        row.dwIndex = lo_index;
        row.dwAdminStatus = 9u;
        memcpy(raw + 1u, &row, sizeof(row));
        CHECK(pSetIfEntryToStack((const MIB_IFROW *)(const void *)(raw + 1u), FALSE) == ERROR_INVALID_PARAMETER);

        row.dwAdminStatus = 2u;
        memcpy(raw + 1u, &row, sizeof(row));
        CHECK(pSetIfEntryToStack((const MIB_IFROW *)(const void *)(raw + 1u), FALSE) == ERROR_NOT_SUPPORTED);
        CHECK(raw[0] == 0x5Au && raw[sizeof(MIB_IFROW) + 1u] == 0x5Au);

        if (nic_index != 0u) {
            DWORD toggled = (nic_orig_admin == 1u) ? 2u : 1u;
            row.dwIndex = nic_index;
            row.dwAdminStatus = toggled;
            memcpy(raw + 1u, &row, sizeof(row));
            DWORD rc = pSetIfEntryToStack((const MIB_IFROW *)(const void *)(raw + 1u), TRUE);
            CHECK(rc == ERROR_SUCCESS || rc == ERROR_ACCESS_DENIED);
            CHECK(raw[0] == 0x5Au && raw[sizeof(MIB_IFROW) + 1u] == 0x5Au);
            if (rc == ERROR_SUCCESS) {
                MIB_IFROW check_pub, check_stack;
                memset(&check_pub, 0, sizeof(check_pub));
                check_pub.dwIndex = nic_index;
                CHECK(pGetIfEntry(&check_pub) == ERROR_SUCCESS);
                CHECK(check_pub.dwAdminStatus == toggled);

                memset(&check_stack, 0, sizeof(check_stack));
                CHECK(pGetIfEntryFromStack(&check_stack, nic_index, TRUE) == ERROR_SUCCESS);
                CHECK(check_stack.dwAdminStatus == toggled);

                /* Restore original admin status and confirm readback. */
                row.dwAdminStatus = nic_orig_admin;
                memcpy(raw + 1u, &row, sizeof(row));
                CHECK(pSetIfEntryToStack((const MIB_IFROW *)(const void *)(raw + 1u), FALSE) == ERROR_SUCCESS);
                CHECK(pGetIfEntryFromStack(&check_stack, nic_index, FALSE) == ERROR_SUCCESS);
                CHECK(check_stack.dwAdminStatus == nic_orig_admin);
            }
        }
    }

    /* 2. SetIpForwardEntryToStack & SetIpRouteEntryToStack */
    {
        CHECK(pSetIpForwardEntryToStack(NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pSetIpRouteEntryToStack(NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pSetIpForwardEntryToStack((const void *)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);
        CHECK(pSetIpRouteEntryToStack((const void *)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);
        CHECK(pSetIpForwardEntryToStack(boundary - 16) == ERROR_INVALID_PARAMETER);
        CHECK(pSetIpRouteEntryToStack(boundary - 16) == ERROR_INVALID_PARAMETER);

        const DWORD test_dest = 0x806433C6u; /* 198.51.100.128 (RFC 5737 TEST-NET-2) */
        const DWORD test_mask = 0xC0FFFFFFu; /* 255.255.255.192 (/26) */
        const DWORD lo_ip = 0x0100007Fu;     /* 127.0.0.1 */
        const DWORD gw_ip = 0x016433C6u;     /* 198.51.100.1 */

        BYTE fwd_raw[sizeof(MIB_IPFORWARDROW) + 2u];
        BYTE rte_raw[sizeof(TEST_IP_ROUTE_ENTRY) + 2u];
        memset(fwd_raw, 0x6B, sizeof(fwd_raw));
        memset(rte_raw, 0x7C, sizeof(rte_raw));

        /* Validation errors before ACL. */
        MIB_IPFORWARDROW bad_fwd;
        memset(&bad_fwd, 0, sizeof(bad_fwd));
        bad_fwd.dwForwardDest = test_dest;
        bad_fwd.dwForwardMask = 0xFF00FF00u; /* non-contiguous */
        bad_fwd.dwForwardIfIndex = lo_index;
        bad_fwd.dwForwardType = MIB_IPROUTE_TYPE_DIRECT;
        bad_fwd.dwForwardProto = MIB_IPPROTO_NETMGMT;
        bad_fwd.dwForwardMetric1 = 200u;
        memcpy(fwd_raw + 1u, &bad_fwd, sizeof(bad_fwd));
        CHECK(pSetIpForwardEntryToStack(fwd_raw + 1u) == ERROR_INVALID_PARAMETER);

        TEST_IP_ROUTE_ENTRY bad_rte;
        memset(&bad_rte, 0, sizeof(bad_rte));
        bad_rte.ire_dest = test_dest;
        bad_rte.ire_index = lo_index;
        bad_rte.ire_metric1 = 200u;
        bad_rte.ire_type = 9u; /* invalid */
        bad_rte.ire_proto = MIB_IPPROTO_NETMGMT;
        bad_rte.ire_mask = test_mask;
        memcpy(rte_raw + 1u, &bad_rte, sizeof(bad_rte));
        CHECK(pSetIpRouteEntryToStack(rte_raw + 1u) == ERROR_INVALID_PARAMETER);

        bad_fwd.dwForwardMask = test_mask;
        bad_fwd.dwForwardIfIndex = 0x00FFFFFEu;
        memcpy(fwd_raw + 1u, &bad_fwd, sizeof(bad_fwd));
        CHECK(pSetIpForwardEntryToStack(fwd_raw + 1u) == ERROR_FILE_NOT_FOUND);

        /* Valid direct route via SetIpForwardEntryToStack (unaligned). */
        MIB_IPFORWARDROW fwd;
        memset(&fwd, 0, sizeof(fwd));
        fwd.dwForwardDest = test_dest;
        fwd.dwForwardMask = test_mask;
        fwd.dwForwardNextHop = 0u;
        fwd.dwForwardIfIndex = lo_index;
        fwd.dwForwardType = MIB_IPROUTE_TYPE_DIRECT;
        fwd.dwForwardProto = MIB_IPPROTO_NETMGMT;
        fwd.dwForwardMetric1 = 240u;
        memcpy(fwd_raw + 1u, &fwd, sizeof(fwd));

        DWORD fwd_rc = pSetIpForwardEntryToStack(fwd_raw + 1u);
        CHECK(fwd_rc == ERROR_SUCCESS || fwd_rc == ERROR_ACCESS_DENIED);
        CHECK(fwd_raw[0] == 0x6Bu && fwd_raw[sizeof(MIB_IPFORWARDROW) + 1u] == 0x6Bu);

        if (fwd_rc == ERROR_SUCCESS) {
            DWORD seen_metric = 0;
            CHECK(find_forward_metric(heap, pGetIpForwardTable, pGetIpForwardTableFromStack,
                                      test_dest, test_mask, lo_index, &seen_metric));
            CHECK(seen_metric == 240u);

            /* Update metric via SetIpRouteEntryToStack (unaligned) using 127.0.0.1 next hop. */
            TEST_IP_ROUTE_ENTRY rte;
            memset(&rte, 0, sizeof(rte));
            rte.ire_dest = test_dest;
            rte.ire_index = lo_index;
            rte.ire_metric1 = 275u;
            rte.ire_nexthop = lo_ip;
            rte.ire_type = MIB_IPROUTE_TYPE_DIRECT;
            rte.ire_proto = MIB_IPPROTO_NETMGMT;
            rte.ire_mask = test_mask;
            memcpy(rte_raw + 1u, &rte, sizeof(rte));
            CHECK(pSetIpRouteEntryToStack(rte_raw + 1u) == ERROR_SUCCESS);
            CHECK(rte_raw[0] == 0x7Cu && rte_raw[sizeof(TEST_IP_ROUTE_ENTRY) + 1u] == 0x7Cu);

            CHECK(find_forward_metric(heap, pGetIpForwardTable, pGetIpForwardTableFromStack,
                                      test_dest, test_mask, lo_index, &seen_metric));
            CHECK(seen_metric == 275u);

            /* Delete via SetIpForwardEntryToStack(dwForwardType = 2); second delete -> ERROR_NOT_FOUND. */
            fwd.dwForwardNextHop = lo_ip;
            fwd.dwForwardType = MIB_IPROUTE_TYPE_INVALID;
            memcpy(fwd_raw + 1u, &fwd, sizeof(fwd));
            CHECK(pSetIpForwardEntryToStack(fwd_raw + 1u) == ERROR_SUCCESS);
            CHECK(!find_forward_metric(heap, pGetIpForwardTable, pGetIpForwardTableFromStack,
                                       test_dest, test_mask, lo_index, NULL));
            CHECK(pSetIpForwardEntryToStack(fwd_raw + 1u) == ERROR_NOT_FOUND);

            /* Create indirect route via SetIpRouteEntryToStack, delete via SetIpRouteEntryToStack(type = 2). */
            rte.ire_nexthop = gw_ip;
            rte.ire_type = MIB_IPROUTE_TYPE_INDIRECT;
            rte.ire_metric1 = 290u;
            memcpy(rte_raw + 1u, &rte, sizeof(rte));
            CHECK(pSetIpRouteEntryToStack(rte_raw + 1u) == ERROR_SUCCESS);
            CHECK(find_forward_metric(heap, pGetIpForwardTable, pGetIpForwardTableFromStack,
                                      test_dest, test_mask, lo_index, &seen_metric));
            CHECK(seen_metric == 290u);

            rte.ire_type = MIB_IPROUTE_TYPE_INVALID;
            memcpy(rte_raw + 1u, &rte, sizeof(rte));
            CHECK(pSetIpRouteEntryToStack(rte_raw + 1u) == ERROR_SUCCESS);
            CHECK(!find_forward_metric(heap, pGetIpForwardTable, pGetIpForwardTableFromStack,
                                       test_dest, test_mask, lo_index, NULL));
            CHECK(pSetIpRouteEntryToStack(rte_raw + 1u) == ERROR_NOT_FOUND);
        } else {
            TEST_IP_ROUTE_ENTRY rte;
            memset(&rte, 0, sizeof(rte));
            rte.ire_dest = test_dest;
            rte.ire_index = lo_index;
            rte.ire_metric1 = 240u;
            rte.ire_nexthop = 0u;
            rte.ire_type = MIB_IPROUTE_TYPE_DIRECT;
            rte.ire_proto = MIB_IPPROTO_NETMGMT;
            rte.ire_mask = test_mask;
            memcpy(rte_raw + 1u, &rte, sizeof(rte));
            CHECK(pSetIpRouteEntryToStack(rte_raw + 1u) == ERROR_ACCESS_DENIED);
        }
    }

    /* 3. SetIpNetEntryToStack */
    {
        CHECK(pSetIpNetEntryToStack(NULL, FALSE) == ERROR_INVALID_PARAMETER);
        CHECK(pSetIpNetEntryToStack((const MIB_IPNETROW *)(uintptr_t)0x1000u, TRUE) == ERROR_INVALID_PARAMETER);
        CHECK(pSetIpNetEntryToStack((const MIB_IPNETROW *)(const void *)(boundary - 8), FALSE) ==
              ERROR_INVALID_PARAMETER);

        const DWORD net_ip = 0xC26433C6u; /* 198.51.100.194 */
        BYTE raw[sizeof(MIB_IPNETROW) + 2u];
        memset(raw, 0x8D, sizeof(raw));

        MIB_IPNETROW row;
        memset(&row, 0, sizeof(row));
        row.dwIndex = lo_index;
        row.dwPhysAddrLen = 6u;
        row.bPhysAddr[0] = 0x02u;
        row.bPhysAddr[1] = 0x94u;
        row.bPhysAddr[2] = 0x01u;
        row.bPhysAddr[3] = 0x02u;
        row.bPhysAddr[4] = 0x03u;
        row.bPhysAddr[5] = 0x04u;
        row.dwAddr = net_ip;
        row.dwType = 5u; /* invalid */
        memcpy(raw + 1u, &row, sizeof(row));
        CHECK(pSetIpNetEntryToStack((const MIB_IPNETROW *)(const void *)(raw + 1u), FALSE) == ERROR_INVALID_PARAMETER);

        row.dwType = MIB_IPNET_TYPE_DYNAMIC;
        row.dwPhysAddrLen = 9u; /* > 8 */
        memcpy(raw + 1u, &row, sizeof(row));
        CHECK(pSetIpNetEntryToStack((const MIB_IPNETROW *)(const void *)(raw + 1u), FALSE) == ERROR_INVALID_PARAMETER);

        row.dwPhysAddrLen = 6u;
        memcpy(raw + 1u, &row, sizeof(row));
        DWORD net_rc = pSetIpNetEntryToStack((const MIB_IPNETROW *)(const void *)(raw + 1u), TRUE);
        CHECK(net_rc == ERROR_SUCCESS || net_rc == ERROR_ACCESS_DENIED);
        CHECK(raw[0] == 0x8Du && raw[sizeof(MIB_IPNETROW) + 1u] == 0x8Du);

        if (net_rc == ERROR_SUCCESS) {
            MIB_IPNETROW got;
            CHECK(find_net_entry(heap, pGetIpNetTable, pGetIpNetTableFromStack, lo_index, net_ip, &got));
            CHECK(got.dwPhysAddrLen == 6u && got.dwType == MIB_IPNET_TYPE_DYNAMIC);
            CHECK(memcmp(got.bPhysAddr, row.bPhysAddr, 6u) == 0);

            BYTE arp_mac[8];
            ULONG arp_len = 6u;
            memset(arp_mac, 0, sizeof(arp_mac));
            CHECK(pSendARP(net_ip, 0u, arp_mac, &arp_len) == ERROR_SUCCESS);
            CHECK(arp_len == 6u && memcmp(arp_mac, row.bPhysAddr, 6u) == 0);

            /* Upsert to static with updated MAC; FlushIpNetTableFromStack retains static entry. */
            row.bPhysAddr[5] = 0xDDu;
            row.dwType = MIB_IPNET_TYPE_STATIC;
            memcpy(raw + 1u, &row, sizeof(row));
            CHECK(pSetIpNetEntryToStack((const MIB_IPNETROW *)(const void *)(raw + 1u), FALSE) == ERROR_SUCCESS);
            CHECK(pFlushIpNetFromStack(lo_index) == ERROR_SUCCESS);
            CHECK(find_net_entry(heap, pGetIpNetTable, pGetIpNetTableFromStack, lo_index, net_ip, &got));
            CHECK(got.dwType == MIB_IPNET_TYPE_STATIC && got.bPhysAddr[5] == 0xDDu);

            /* Delete via dwType = 2; second delete -> ERROR_NOT_FOUND. */
            row.dwType = MIB_IPNET_TYPE_INVALID;
            memcpy(raw + 1u, &row, sizeof(row));
            CHECK(pSetIpNetEntryToStack((const MIB_IPNETROW *)(const void *)(raw + 1u), FALSE) == ERROR_SUCCESS);
            CHECK(!find_net_entry(heap, pGetIpNetTable, pGetIpNetTableFromStack, lo_index, net_ip, NULL));
            CHECK(pSetIpNetEntryToStack((const MIB_IPNETROW *)(const void *)(raw + 1u), FALSE) == ERROR_NOT_FOUND);
        }
    }

    /* 4. SetIpStatsToStack */
    {
        CHECK(pSetIpStatsToStack(NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pSetIpStatsToStack((const void *)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);
        /* Full 92-byte MIB_IPSTATS must be readable. */
        DWORD short_hdr[2] = { 2u, 64u };
        memcpy(boundary - 16, short_hdr, sizeof(short_hdr));
        CHECK(pSetIpStatsToStack(boundary - 16) == ERROR_INVALID_PARAMETER);

        MIB_IPSTATS orig_stats;
        memset(&orig_stats, 0, sizeof(orig_stats));
        CHECK(pGetIpStatistics(&orig_stats) == ERROR_SUCCESS);

        BYTE raw[sizeof(MIB_IPSTATS) + 2u];
        memset(raw, 0x9E, sizeof(raw));
        MIB_IPSTATS st;
        memset(&st, 0, sizeof(st));
        st.dwForwarding = 0u;
        st.dwDefaultTTL = 64u;
        memcpy(raw + 1u, &st, sizeof(st));
        CHECK(pSetIpStatsToStack(raw + 1u) == ERROR_INVALID_PARAMETER);

        st.dwForwarding = 2u;
        st.dwDefaultTTL = 256u;
        memcpy(raw + 1u, &st, sizeof(st));
        CHECK(pSetIpStatsToStack(raw + 1u) == ERROR_INVALID_PARAMETER);

        st.dwDefaultTTL = 73u;
        memcpy(raw + 1u, &st, sizeof(st));
        DWORD st_rc = pSetIpStatsToStack(raw + 1u);
        CHECK(st_rc == ERROR_SUCCESS || st_rc == ERROR_ACCESS_DENIED);
        CHECK(raw[0] == 0x9Eu && raw[sizeof(MIB_IPSTATS) + 1u] == 0x9Eu);

        if (st_rc == ERROR_SUCCESS) {
            MIB_IPSTATS read_pub, read_stack;
            memset(&read_pub, 0, sizeof(read_pub));
            memset(&read_stack, 0, sizeof(read_stack));
            CHECK(pGetIpStatistics(&read_pub) == ERROR_SUCCESS);
            CHECK(pGetIpStatsFromStack(&read_stack) == ERROR_SUCCESS);
            CHECK(read_pub.dwDefaultTTL == 73u && read_stack.dwDefaultTTL == 73u);

            /* Forwarding=1 rejected with ERROR_NOT_SUPPORTED without mutating TTL. */
            st.dwForwarding = 1u;
            st.dwDefaultTTL = 99u;
            memcpy(raw + 1u, &st, sizeof(st));
            CHECK(pSetIpStatsToStack(raw + 1u) == ERROR_NOT_SUPPORTED);
            CHECK(pGetIpStatsFromStack(&read_stack) == ERROR_SUCCESS && read_stack.dwDefaultTTL == 73u);

            /* Restore original TTL if in 1..=255. */
            if (orig_stats.dwDefaultTTL >= 1u && orig_stats.dwDefaultTTL <= 255u) {
                st.dwForwarding = 2u;
                st.dwDefaultTTL = orig_stats.dwDefaultTTL;
                memcpy(raw + 1u, &st, sizeof(st));
                CHECK(pSetIpStatsToStack(raw + 1u) == ERROR_SUCCESS);
            }
        }
    }

    /* 5. SetTcpEntryToStack (strictly guest-owned loopback 127.0.0.1 pair) */
    {
        CHECK(pSetTcpEntryToStack(NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pSetTcpEntryToStack((const void *)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);
        CHECK(pSetTcpEntryToStack(boundary - 8) == ERROR_INVALID_PARAMETER);

        WSADATA wsa;
        memset(&wsa, 0, sizeof(wsa));
        CHECK(pWSAStartup(0x0202u, &wsa) == 0);

        SOCKET listener = pSocket(AF_INET, SOCK_STREAM, 0);
        SOCKET client = pSocket(AF_INET, SOCK_STREAM, 0);
        CHECK(listener != INVALID_SOCKET && client != INVALID_SOCKET);

        struct sockaddr_in listen_sa;
        memset(&listen_sa, 0, sizeof(listen_sa));
        listen_sa.sin_family = AF_INET;
        listen_sa.sin_addr.s_addr = 0x0100007Fu; /* 127.0.0.1 */
        listen_sa.sin_port = 0u;
        CHECK(pBind(listener, (const struct sockaddr *)&listen_sa, (int)sizeof(listen_sa)) == 0);
        CHECK(pListen(listener, 1) == 0);
        int slen = (int)sizeof(listen_sa);
        CHECK(pGetsockname(listener, (struct sockaddr *)&listen_sa, &slen) == 0);

        CHECK(pConnect(client, (const struct sockaddr *)&listen_sa, (int)sizeof(listen_sa)) == 0);
        SOCKET accepted = pAccept(listener, NULL, NULL);
        CHECK(accepted != INVALID_SOCKET);

        struct sockaddr_in client_sa;
        memset(&client_sa, 0, sizeof(client_sa));
        int clen = (int)sizeof(client_sa);
        CHECK(pGetsockname(client, (struct sockaddr *)&client_sa, &clen) == 0);

        BYTE raw[sizeof(MIB_TCPROW) + 2u];
        memset(raw, 0x4E, sizeof(raw));
        MIB_TCPROW row;
        memset(&row, 0, sizeof(row));
        row.dwState = 5u; /* ESTAB -> invalid for SetTcpEntryToStack */
        row.dwLocalAddr = client_sa.sin_addr.s_addr;
        row.dwLocalPort = (DWORD)client_sa.sin_port;
        row.dwRemoteAddr = listen_sa.sin_addr.s_addr;
        row.dwRemotePort = (DWORD)listen_sa.sin_port;
        memcpy(raw + 1u, &row, sizeof(row));
        CHECK(pSetTcpEntryToStack(raw + 1u) == ERROR_INVALID_PARAMETER);

        row.dwState = MIB_TCP_STATE_DELETE_TCB;
        memcpy(raw + 1u, &row, sizeof(row));
        DWORD tcp_rc = pSetTcpEntryToStack(raw + 1u);
        CHECK(tcp_rc == ERROR_SUCCESS || tcp_rc == ERROR_ACCESS_DENIED);
        CHECK(raw[0] == 0x4Eu && raw[sizeof(MIB_TCPROW) + 1u] == 0x4Eu);

        if (tcp_rc == ERROR_SUCCESS) {
            CHECK(pSetTcpEntryToStack(raw + 1u) == ERROR_NOT_FOUND);

            ULONG tcp_sz = 0;
            (void)pGetTcpTable(NULL, &tcp_sz, TRUE);
            DWORD cap = (tcp_sz >= 4u ? tcp_sz : 4u) + 16u * (DWORD)sizeof(MIB_TCPROW);
            BYTE *tbl = (BYTE *)HeapAlloc(heap, HEAP_ZERO_MEMORY, cap);
            CHECK(tbl != NULL);
            CHECK(pGetTcpTableFromStack(tbl, cap, TRUE) == ERROR_SUCCESS);
            DWORD cnt = read_u32(tbl);
            for (DWORD i = 0; i < cnt; i++) {
                MIB_TCPROW e;
                memcpy(&e, tbl + 4u + (size_t)i * sizeof(MIB_TCPROW), sizeof(e));
                CHECK(!(e.dwLocalAddr == row.dwLocalAddr
                        && (e.dwLocalPort & 0xFFFFu) == (row.dwLocalPort & 0xFFFFu)
                        && e.dwRemoteAddr == row.dwRemoteAddr
                        && (e.dwRemotePort & 0xFFFFu) == (row.dwRemotePort & 0xFFFFu)));
            }
            CHECK(HeapFree(heap, 0, tbl));
        }

        CHECK(pClosesocket(accepted) == 0);
        CHECK(pClosesocket(client) == 0);
        CHECK(pClosesocket(listener) == 0);
        CHECK(pWSACleanup() == 0);
    }

    CHECK(VirtualFree(guard_pages, 0, MEM_RELEASE));
    CHECK(FreeLibrary(ws2));
    CHECK(FreeLibrary(ip));
    puts("PASS zero_set94");
    return 0;
}
