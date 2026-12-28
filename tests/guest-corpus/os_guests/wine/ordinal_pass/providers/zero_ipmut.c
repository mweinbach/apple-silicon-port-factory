#undef _WIN32_WINNT
#define _WIN32_WINNT 0x0A00
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <iphlpapi.h>
#include <netioapi.h>
#undef _WIN32_WINNT
#undef WIN32_LEAN_AND_MEAN
#include "check.h"
#include <stddef.h>

#ifndef MIB_IPPROTO_NETMGMT
#define MIB_IPPROTO_NETMGMT 3u
#endif
#ifndef ERROR_OBJECT_ALREADY_EXISTS
#define ERROR_OBJECT_ALREADY_EXISTS 5010u
#endif

_Static_assert(sizeof(MIB_IPFORWARD_ROW2) == 104, "MIB_IPFORWARD_ROW2 size");
_Static_assert(offsetof(MIB_IPFORWARD_ROW2, NextHop) == 44, "MIB_IPFORWARD_ROW2 NextHop");
_Static_assert(offsetof(MIB_IPFORWARD_ROW2, Metric) == 84, "MIB_IPFORWARD_ROW2 Metric");
_Static_assert(sizeof(MIB_IPNET_ROW2) == 88, "MIB_IPNET_ROW2 size");
_Static_assert(offsetof(MIB_IPNET_ROW2, InterfaceIndex) == 28, "MIB_IPNET_ROW2 InterfaceIndex");
_Static_assert(offsetof(MIB_IPNET_ROW2, InterfaceLuid) == 32, "MIB_IPNET_ROW2 InterfaceLuid");
_Static_assert(sizeof(MIB_IPINTERFACE_ROW) == 168, "MIB_IPINTERFACE_ROW size");
_Static_assert(offsetof(MIB_IPINTERFACE_ROW, NlMtu) == 152, "MIB_IPINTERFACE_ROW NlMtu");
_Static_assert(sizeof(MIB_UNICASTIPADDRESS_ROW) == 80, "MIB_UNICASTIPADDRESS_ROW size");
_Static_assert(offsetof(MIB_UNICASTIPADDRESS_ROW, InterfaceLuid) == 32, "MIB_UNICASTIPADDRESS_ROW Luid");
_Static_assert(sizeof(MIB_IPSTATS) == 92, "MIB_IPSTATS size");

typedef DWORD (WINAPI *get_if_table_fn)(PMIB_IFTABLE, PULONG, BOOL);
typedef DWORD (WINAPI *idx_to_luid_fn)(ULONG, NET_LUID *);
typedef DWORD (WINAPI *row_const_fn)(const void *);
typedef DWORD (WINAPI *row_mut_fn)(void *);
typedef VOID  (WINAPI *row_init_fn)(void *);
typedef DWORD (WINAPI *flush_net2_fn)(ADDRESS_FAMILY, NET_IFINDEX);
typedef DWORD (WINAPI *set_ip_stats_ex_fn)(const void *, ULONG);
typedef DWORD (WINAPI *get_ip_stats_ex_fn)(PMIB_IPSTATS, ULONG);

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE ip = LoadLibraryW(L"iphlpapi.dll");
    CHECK(ip && is_port_builtin(ip));

    /* Existing helpers */
    GET(ip, get_if_table_fn, pGetIfTable, GetIfTable);
    GET(ip, idx_to_luid_fn, pIndexToLuid, ConvertInterfaceIndexToLuid);
    GET(ip, row_init_fn, pInitRoute, InitializeIpForwardEntry);
    GET(ip, row_mut_fn, pGetRoute2, GetIpForwardEntry2);
    GET(ip, row_mut_fn, pGetIfEntry, GetIpInterfaceEntry);
    GET(ip, row_init_fn, pInitUnicast, InitializeUnicastIpAddressEntry);
    GET(ip, row_mut_fn, pGetUnicast, GetUnicastIpAddressEntry);
    GET(ip, get_ip_stats_ex_fn, pGetIpStatsEx, GetIpStatisticsEx);
    GET(ip, row_const_fn, pCreateIpNet, CreateIpNetEntry);

    /* 13 documented Win64 IP Helper providers */
    GET(ip, row_const_fn, pCreateRoute2, CreateIpForwardEntry2);
    GET(ip, row_const_fn, pSetRoute2, SetIpForwardEntry2);
    GET(ip, row_const_fn, pDeleteRoute2, DeleteIpForwardEntry2);
    GET(ip, row_mut_fn, pGetNet2, GetIpNetEntry2);
    GET(ip, row_const_fn, pCreateNet2, CreateIpNetEntry2);
    GET(ip, row_mut_fn, pSetNet2, SetIpNetEntry2);
    GET(ip, row_const_fn, pDeleteNet2, DeleteIpNetEntry2);
    GET(ip, flush_net2_fn, pFlushNet2, FlushIpNetTable2);
    GET(ip, row_mut_fn, pSetIfEntry, SetIpInterfaceEntry);
    GET(ip, set_ip_stats_ex_fn, pSetIpStatsEx, SetIpStatisticsEx);
    GET(ip, row_const_fn, pCreateUnicast, CreateUnicastIpAddressEntry);
    GET(ip, row_const_fn, pSetUnicast, SetUnicastIpAddressEntry);
    GET(ip, row_const_fn, pDeleteUnicast, DeleteUnicastIpAddressEntry);

    /* Find loopback interface */
    ULONG if_size = 0;
    CHECK(pGetIfTable(NULL, &if_size, TRUE) == ERROR_INSUFFICIENT_BUFFER && if_size >= sizeof(DWORD));
    PMIB_IFTABLE if_table = (PMIB_IFTABLE)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, if_size);
    CHECK(if_table);
    CHECK(pGetIfTable(if_table, &if_size, TRUE) == NO_ERROR && if_table->dwNumEntries > 0);
    DWORD lo_index = 0;
    for (DWORD i = 0; i < if_table->dwNumEntries; ++i) {
        if (if_table->table[i].dwType == IF_TYPE_SOFTWARE_LOOPBACK) {
            lo_index = if_table->table[i].dwIndex;
            break;
        }
    }
    CHECK(lo_index != 0);
    HeapFree(GetProcessHeap(), 0, if_table);

    NET_LUID lo_luid;
    memset(&lo_luid, 0, sizeof(lo_luid));
    CHECK(pIndexToLuid(lo_index, &lo_luid) == NO_ERROR && lo_luid.Value != 0);

    /* 1. CreateIpForwardEntry2 / SetIpForwardEntry2 / DeleteIpForwardEntry2 */
    CHECK(pCreateRoute2(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pSetRoute2(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pDeleteRoute2(NULL) == ERROR_INVALID_PARAMETER);

    BYTE rraw[sizeof(MIB_IPFORWARD_ROW2) + 2];
    memset(rraw, 0x5a, sizeof(rraw));
    pInitRoute(rraw + 1);
    MIB_IPFORWARD_ROW2 r4;
    memcpy(&r4, rraw + 1, sizeof(r4));
    r4.InterfaceLuid = lo_luid;
    r4.InterfaceIndex = lo_index + 500; /* mismatched */
    r4.DestinationPrefix.Prefix.si_family = AF_INET;
    r4.DestinationPrefix.Prefix.Ipv4.sin_addr.s_addr = 0x006433c6u; /* 198.51.100.0 */
    r4.DestinationPrefix.PrefixLength = 24;
    r4.NextHop.si_family = AF_INET;
    memcpy(rraw + 1, &r4, sizeof(r4));
    CHECK(pCreateRoute2(rraw + 1) == ERROR_INVALID_PARAMETER);

    r4.InterfaceIndex = lo_index;
    r4.DestinationPrefix.Prefix.Ipv4.sin_addr.s_addr = 0x016433c6u; /* non-zero host bit */
    memcpy(rraw + 1, &r4, sizeof(r4));
    CHECK(pCreateRoute2(rraw + 1) == ERROR_INVALID_PARAMETER);

    r4.DestinationPrefix.Prefix.Ipv4.sin_addr.s_addr = 0x006433c6u;
    r4.Metric = 44;
    r4.Protocol = MIB_IPPROTO_NETMGMT;
    memcpy(rraw + 1, &r4, sizeof(r4));
    DWORD r4_rc = pCreateRoute2(rraw + 1);
    CHECK(r4_rc == ERROR_ACCESS_DENIED || r4_rc == NO_ERROR);
    if (r4_rc == NO_ERROR) {
        CHECK(pCreateRoute2(rraw + 1) == ERROR_OBJECT_ALREADY_EXISTS);
        MIB_IPFORWARD_ROW2 qr;
        memset(&qr, 0, sizeof(qr));
        qr.InterfaceLuid = lo_luid;
        qr.DestinationPrefix = r4.DestinationPrefix;
        qr.NextHop = r4.NextHop;
        CHECK(pGetRoute2(&qr) == NO_ERROR && qr.Metric == 44);
        r4.Metric = 58;
        memcpy(rraw + 1, &r4, sizeof(r4));
        CHECK(pSetRoute2(rraw + 1) == NO_ERROR);
        memset(&qr, 0, sizeof(qr));
        qr.InterfaceLuid = lo_luid;
        qr.DestinationPrefix = r4.DestinationPrefix;
        qr.NextHop = r4.NextHop;
        CHECK(pGetRoute2(&qr) == NO_ERROR && qr.Metric == 58);
        CHECK(pDeleteRoute2(rraw + 1) == NO_ERROR);
        CHECK(pDeleteRoute2(rraw + 1) == ERROR_NOT_FOUND);
        CHECK(pGetRoute2(&qr) == ERROR_NOT_FOUND);
    } else {
        CHECK(pSetRoute2(rraw + 1) == ERROR_ACCESS_DENIED);
        CHECK(pDeleteRoute2(rraw + 1) == ERROR_ACCESS_DENIED);
    }
    CHECK(rraw[0] == 0x5a && rraw[sizeof(MIB_IPFORWARD_ROW2) + 1] == 0x5a);

    /* 2. GetIpNetEntry2 / CreateIpNetEntry2 / SetIpNetEntry2 / DeleteIpNetEntry2 / FlushIpNetTable2 */
    CHECK(pGetNet2(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pCreateNet2(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pSetNet2(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pDeleteNet2(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pFlushNet2(99, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pFlushNet2(AF_INET, 0x00ffffffu) == ERROR_NOT_FOUND);

    BYTE nraw[sizeof(MIB_IPNET_ROW2) + 2];
    memset(nraw, 0xa5, sizeof(nraw));
    MIB_IPNET_ROW2 n4;
    memset(&n4, 0, sizeof(n4));
    n4.Address.si_family = AF_INET;
    n4.Address.Ipv4.sin_addr.s_addr = 0x010000e0u; /* 224.0.0.1 multicast */
    n4.InterfaceLuid = lo_luid;
    n4.InterfaceIndex = lo_index;
    n4.PhysicalAddressLength = 6;
    memcpy(nraw + 1, &n4, sizeof(n4));
    CHECK(pCreateNet2(nraw + 1) == ERROR_INVALID_PARAMETER);

    n4.Address.Ipv4.sin_addr.s_addr = 0x476433c6u; /* 198.51.100.71 */
    n4.PhysicalAddress[0] = 0x02;
    n4.PhysicalAddress[5] = 0x71;
    memcpy(nraw + 1, &n4, sizeof(n4));
    DWORD n4_rc = pCreateNet2(nraw + 1);
    CHECK(n4_rc == ERROR_ACCESS_DENIED || n4_rc == NO_ERROR);
    if (n4_rc == NO_ERROR) {
        CHECK(pCreateNet2(nraw + 1) == ERROR_OBJECT_ALREADY_EXISTS);
        BYTE qnraw[sizeof(MIB_IPNET_ROW2) + 2];
        memset(qnraw, 0x33, sizeof(qnraw));
        MIB_IPNET_ROW2 qn;
        memset(&qn, 0, sizeof(qn));
        qn.Address = n4.Address;
        qn.InterfaceLuid = lo_luid;
        memcpy(qnraw + 1, &qn, sizeof(qn));
        CHECK(pGetNet2(qnraw + 1) == NO_ERROR);
        memcpy(&qn, qnraw + 1, sizeof(qn));
        CHECK(qn.PhysicalAddressLength == 6 && qn.PhysicalAddress[5] == 0x71 && qn.State == NlnsPermanent);
        CHECK(qnraw[0] == 0x33 && qnraw[sizeof(MIB_IPNET_ROW2) + 1] == 0x33);

        n4.PhysicalAddress[5] = 0x72;
        memcpy(nraw + 1, &n4, sizeof(n4));
        CHECK(pSetNet2(nraw + 1) == NO_ERROR);
        memset(&qn, 0, sizeof(qn));
        qn.Address = n4.Address;
        qn.InterfaceLuid = lo_luid;
        CHECK(pGetNet2(&qn) == NO_ERROR && qn.PhysicalAddress[5] == 0x72);

        /* Dynamic entry removed by FlushIpNetTable2, permanent entry retained */
        MIB_IPNETROW dyn_net;
        memset(&dyn_net, 0, sizeof(dyn_net));
        dyn_net.dwIndex = lo_index;
        dyn_net.dwPhysAddrLen = 6;
        dyn_net.bPhysAddr[0] = 0x02;
        dyn_net.bPhysAddr[5] = 0x79;
        dyn_net.dwAddr = 0x4f6433c6u; /* 198.51.100.79 */
        dyn_net.dwType = 3;           /* dynamic */
        CHECK(pCreateIpNet(&dyn_net) == NO_ERROR);
        CHECK(pFlushNet2(AF_INET, lo_index) == NO_ERROR);
        MIB_IPNET_ROW2 qdyn;
        memset(&qdyn, 0, sizeof(qdyn));
        qdyn.Address.si_family = AF_INET;
        qdyn.Address.Ipv4.sin_addr.s_addr = dyn_net.dwAddr;
        qdyn.InterfaceLuid = lo_luid;
        CHECK(pGetNet2(&qdyn) == ERROR_NOT_FOUND);
        CHECK(pGetNet2(&qn) == NO_ERROR);

        CHECK(pDeleteNet2(nraw + 1) == NO_ERROR);
        CHECK(pDeleteNet2(nraw + 1) == ERROR_NOT_FOUND);
    } else {
        CHECK(pSetNet2(nraw + 1) == ERROR_ACCESS_DENIED);
        CHECK(pDeleteNet2(nraw + 1) == ERROR_ACCESS_DENIED);
        CHECK(pFlushNet2(AF_INET, lo_index) == ERROR_ACCESS_DENIED);
    }
    CHECK(nraw[0] == 0xa5 && nraw[sizeof(MIB_IPNET_ROW2) + 1] == 0xa5);

    /* 3. SetIpInterfaceEntry */
    CHECK(pSetIfEntry(NULL) == ERROR_INVALID_PARAMETER);
    BYTE iraw[sizeof(MIB_IPINTERFACE_ROW) + 2];
    memset(iraw, 0x5a, sizeof(iraw));
    MIB_IPINTERFACE_ROW ifrow;
    memset(&ifrow, 0, sizeof(ifrow));
    ifrow.Family = AF_INET;
    ifrow.InterfaceLuid = lo_luid;
    memcpy(iraw + 1, &ifrow, sizeof(ifrow));
    CHECK(pGetIfEntry(iraw + 1) == NO_ERROR);
    MIB_IPINTERFACE_ROW saved_if;
    memcpy(&saved_if, iraw + 1, sizeof(saved_if));

    ifrow = saved_if;
    ifrow.SitePrefixLength = 8; /* invalid for AF_INET */
    memcpy(iraw + 1, &ifrow, sizeof(ifrow));
    CHECK(pSetIfEntry(iraw + 1) == ERROR_INVALID_PARAMETER);

    ifrow.SitePrefixLength = 0;
    ifrow.NlMtu = 40; /* below IPv4 minimum */
    memcpy(iraw + 1, &ifrow, sizeof(ifrow));
    CHECK(pSetIfEntry(iraw + 1) == ERROR_INVALID_PARAMETER);

    ifrow.NlMtu = 1480;
    ifrow.UseAutomaticMetric = FALSE;
    ifrow.Metric = 39;
    memcpy(iraw + 1, &ifrow, sizeof(ifrow));
    DWORD if_rc = pSetIfEntry(iraw + 1);
    CHECK(if_rc == ERROR_ACCESS_DENIED || if_rc == NO_ERROR);
    if (if_rc == NO_ERROR) {
        MIB_IPINTERFACE_ROW qif;
        memset(&qif, 0, sizeof(qif));
        qif.Family = AF_INET;
        qif.InterfaceLuid = lo_luid;
        CHECK(pGetIfEntry(&qif) == NO_ERROR && qif.NlMtu == 1480 && qif.Metric == 39);
        saved_if.SitePrefixLength = 0;
        CHECK(pSetIfEntry(&saved_if) == NO_ERROR);
    }
    CHECK(iraw[0] == 0x5a && iraw[sizeof(MIB_IPINTERFACE_ROW) + 1] == 0x5a);

    /* 4. SetIpStatisticsEx */
    CHECK(pSetIpStatsEx(NULL, AF_INET) == ERROR_INVALID_PARAMETER);
    BYTE sraw[10];
    memset(sraw, 0x5a, sizeof(sraw));
    DWORD pair[2] = { 2, 77 };
    memcpy(sraw + 1, pair, sizeof(pair));
    CHECK(pSetIpStatsEx(sraw + 1, 99) == ERROR_INVALID_PARAMETER);
    MIB_IPSTATS saved_v6;
    memset(&saved_v6, 0, sizeof(saved_v6));
    CHECK(pGetIpStatsEx(&saved_v6, AF_INET6) == NO_ERROR);
    DWORD st_rc = pSetIpStatsEx(sraw + 1, AF_INET6);
    CHECK(st_rc == ERROR_ACCESS_DENIED || st_rc == NO_ERROR);
    if (st_rc == NO_ERROR) {
        MIB_IPSTATS after_v6;
        memset(&after_v6, 0, sizeof(after_v6));
        CHECK(pGetIpStatsEx(&after_v6, AF_INET6) == NO_ERROR && after_v6.dwDefaultTTL == 77);
        DWORD restore[2] = { 2, saved_v6.dwDefaultTTL ? saved_v6.dwDefaultTTL : 64 };
        CHECK(pSetIpStatsEx(restore, AF_INET6) == NO_ERROR);
    }
    CHECK(sraw[0] == 0x5a && sraw[9] == 0x5a);

    /* 5. CreateUnicastIpAddressEntry / SetUnicastIpAddressEntry / DeleteUnicastIpAddressEntry */
    CHECK(pCreateUnicast(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pSetUnicast(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pDeleteUnicast(NULL) == ERROR_INVALID_PARAMETER);

    BYTE uraw[sizeof(MIB_UNICASTIPADDRESS_ROW) + 2];
    memset(uraw, 0x5a, sizeof(uraw));
    pInitUnicast(uraw + 1);
    MIB_UNICASTIPADDRESS_ROW u4;
    memcpy(&u4, uraw + 1, sizeof(u4));
    u4.InterfaceLuid = lo_luid;
    u4.InterfaceIndex = lo_index;
    u4.Address.si_family = AF_INET;
    u4.Address.Ipv4.sin_addr.s_addr = 0x0a0200c0u; /* non-loopback on loopback -> invalid */
    u4.OnLinkPrefixLength = 24;
    memcpy(uraw + 1, &u4, sizeof(u4));
    CHECK(pCreateUnicast(uraw + 1) == ERROR_INVALID_PARAMETER);

    u4.Address.Ipv4.sin_addr.s_addr = 0x2a00007fu; /* 127.0.0.42 */
    u4.OnLinkPrefixLength = 8;
    memcpy(uraw + 1, &u4, sizeof(u4));
    DWORD u4_rc = pCreateUnicast(uraw + 1);
    CHECK(u4_rc == ERROR_ACCESS_DENIED || u4_rc == NO_ERROR);
    if (u4_rc == NO_ERROR) {
        CHECK(pCreateUnicast(uraw + 1) == ERROR_OBJECT_ALREADY_EXISTS);
        MIB_UNICASTIPADDRESS_ROW qu;
        memset(&qu, 0, sizeof(qu));
        qu.Address = u4.Address;
        qu.InterfaceLuid = lo_luid;
        CHECK(pGetUnicast(&qu) == NO_ERROR && qu.OnLinkPrefixLength == 8);
        u4.OnLinkPrefixLength = 16;
        u4.SkipAsSource = TRUE;
        memcpy(uraw + 1, &u4, sizeof(u4));
        CHECK(pSetUnicast(uraw + 1) == NO_ERROR);
        memset(&qu, 0, sizeof(qu));
        qu.Address = u4.Address;
        qu.InterfaceLuid = lo_luid;
        CHECK(pGetUnicast(&qu) == NO_ERROR && qu.OnLinkPrefixLength == 16 && qu.SkipAsSource);
        CHECK(pDeleteUnicast(uraw + 1) == NO_ERROR);
        CHECK(pDeleteUnicast(uraw + 1) == ERROR_NOT_FOUND);
        CHECK(pGetUnicast(&qu) == ERROR_NOT_FOUND);
    } else {
        CHECK(pSetUnicast(uraw + 1) == ERROR_ACCESS_DENIED);
        CHECK(pDeleteUnicast(uraw + 1) == ERROR_ACCESS_DENIED);
    }
    CHECK(uraw[0] == 0x5a && uraw[sizeof(MIB_UNICASTIPADDRESS_ROW) + 1] == 0x5a);

    puts("PASS zero_ipmut");
    return 0;
}
