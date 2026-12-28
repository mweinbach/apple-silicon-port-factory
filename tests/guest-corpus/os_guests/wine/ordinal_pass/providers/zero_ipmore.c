#undef _WIN32_WINNT
#include "check.h"
#include <iphlpapi.h>
#include <stddef.h>

#ifndef ERROR_DEV_NOT_EXIST
#define ERROR_DEV_NOT_EXIST 55u
#endif
#ifndef MIB_TCP_STATE_DELETE_TCB
#define MIB_TCP_STATE_DELETE_TCB 12u
#endif
#ifndef MIB_IPPROTO_NETMGMT
#define MIB_IPPROTO_NETMGMT 3u
#endif
#ifndef MIB_IPROUTE_TYPE_DIRECT
#define MIB_IPROUTE_TYPE_DIRECT 3u
#endif

typedef struct {
    WORD Length;
    WORD Pad;
    DWORD Type;
    GUID Guid;
} TEST_NPI_MODULEID;

typedef struct {
    void *Unknown[2];
    const TEST_NPI_MODULEID *Module;
    uintptr_t Table;
    DWORD Store;
    DWORD Action;
    const void *Key;
    DWORD KeySize;
    const void *RwData;
    DWORD RwSize;
} TEST_NSI_SET_ALL_EX;

typedef struct {
    void *Unknown[2];
    const TEST_NPI_MODULEID *Module;
    uintptr_t Table;
    DWORD Store;
    DWORD Action;
    const void *Key;
    DWORD KeySize;
    uintptr_t ParamType;
    const void *Data;
    DWORD DataSize;
    DWORD DataOffset;
} TEST_NSI_SET_PARAM_EX;

typedef struct {
    DWORD NotForwarding;
    DWORD Unk;
    DWORD DefaultTtl;
    DWORD Unk2;
} TEST_NSI_IP_CMPT_RW;

typedef struct {
    DWORD Unk;
    BYTE Prefix[4];
    BYTE PrefixLen;
    BYTE Unk2[3];
    DWORD Unk3[3];
    ULONGLONG Luid;
    ULONGLONG Luid2;
    BYTE NextHop[4];
    DWORD Pad;
} TEST_NSI_IPV4_FWD_KEY;

typedef struct {
    DWORD SitePrefixLen;
    DWORD ValidLifetime;
    DWORD PreferredLifetime;
    DWORD Metric;
    DWORD Protocol;
    BYTE Loopback;
    BYTE Autoconf;
    BYTE Publish;
    BYTE Immortal;
    BYTE Unk[4];
    DWORD Unk2;
} TEST_NSI_IP_FWD_RW;

typedef struct {
    ULONGLONG Luid;
    ULONGLONG Luid2;
    BYTE Addr[4];
    DWORD Pad;
} TEST_NSI_IPV4_NEIGH_KEY;

typedef struct {
    BYTE PhysAddr[32];
} TEST_NSI_IP_NEIGH_RW;

typedef struct {
    BYTE Local[28];
    BYTE Remote[28];
} TEST_NSI_TCP_CONN_KEY;

_Static_assert(sizeof(MIB_IPFORWARDROW) == 56, "MIB_IPFORWARDROW size");
_Static_assert(sizeof(MIB_IPNETROW) == 24, "MIB_IPNETROW size");
_Static_assert(sizeof(MIB_IFROW) == 860, "MIB_IFROW size");
_Static_assert(offsetof(MIB_IFROW, dwIndex) == 0x200, "MIB_IFROW dwIndex offset");
_Static_assert(offsetof(MIB_IFROW, dwAdminStatus) == 0x21c, "MIB_IFROW dwAdminStatus offset");
_Static_assert(sizeof(MIB_TCPROW) == 20, "MIB_TCPROW size");
_Static_assert(sizeof(TEST_NPI_MODULEID) == 24, "NPI_MODULEID size");
_Static_assert(sizeof(TEST_NSI_SET_ALL_EX) == 72, "NsiSetAllParametersEx size");
_Static_assert(offsetof(TEST_NSI_SET_ALL_EX, Module) == 0x10, "SetAllEx Module offset");
_Static_assert(offsetof(TEST_NSI_SET_ALL_EX, Table) == 0x18, "SetAllEx Table offset");
_Static_assert(offsetof(TEST_NSI_SET_ALL_EX, Store) == 0x20, "SetAllEx Store offset");
_Static_assert(offsetof(TEST_NSI_SET_ALL_EX, Action) == 0x24, "SetAllEx Action offset");
_Static_assert(offsetof(TEST_NSI_SET_ALL_EX, Key) == 0x28, "SetAllEx Key offset");
_Static_assert(offsetof(TEST_NSI_SET_ALL_EX, KeySize) == 0x30, "SetAllEx KeySize offset");
_Static_assert(offsetof(TEST_NSI_SET_ALL_EX, RwData) == 0x38, "SetAllEx RwData offset");
_Static_assert(offsetof(TEST_NSI_SET_ALL_EX, RwSize) == 0x40, "SetAllEx RwSize offset");
_Static_assert(sizeof(TEST_NSI_SET_PARAM_EX) == 80, "NsiSetParameterEx size");
_Static_assert(offsetof(TEST_NSI_SET_PARAM_EX, ParamType) == 0x38, "SetParamEx ParamType offset");
_Static_assert(offsetof(TEST_NSI_SET_PARAM_EX, Data) == 0x40, "SetParamEx Data offset");
_Static_assert(offsetof(TEST_NSI_SET_PARAM_EX, DataSize) == 0x48, "SetParamEx DataSize offset");
_Static_assert(offsetof(TEST_NSI_SET_PARAM_EX, DataOffset) == 0x4c, "SetParamEx DataOffset offset");
_Static_assert(sizeof(TEST_NSI_IPV4_FWD_KEY) == 48, "NsiIpv4ForwardKey size");
_Static_assert(sizeof(TEST_NSI_IP_FWD_RW) == 32, "NsiIpForwardRw size");
_Static_assert(sizeof(TEST_NSI_IPV4_NEIGH_KEY) == 24, "NsiIpv4NeighbourKey size");
_Static_assert(sizeof(TEST_NSI_TCP_CONN_KEY) == 56, "NsiTcpConnKey size");

typedef DWORD (WINAPI *nh_name_from_guid_fn)(const GUID *, LPWSTR, PULONG, DWORD, DWORD);
typedef DWORD (WINAPI *nh_guid_from_name_fn)(LPCWSTR, GUID *, DWORD, DWORD);
typedef DWORD (WINAPI *set_adapter_ip_fn)(LPCSTR, DWORD, DWORD, DWORD, DWORD);
typedef DWORD (WINAPI *row_fn)(const void *);
typedef DWORD (WINAPI *get_if_table_fn)(PMIB_IFTABLE, PULONG, BOOL);
typedef DWORD (WINAPI *idx_to_luid_fn)(ULONG, ULONGLONG *);
typedef DWORD (WINAPI *luid_to_guid_fn)(const ULONGLONG *, GUID *);
typedef DWORD (WINAPI *luid_to_alias_fn)(const ULONGLONG *, LPWSTR, SIZE_T);
typedef DWORD (WINAPI *guid_to_str_a_fn)(const GUID *, LPSTR, DWORD);
typedef DWORD (WINAPI *get_ip_stats_fn)(PMIB_IPSTATS);

typedef DWORD (WINAPI *nsi_set_all_ex_fn)(TEST_NSI_SET_ALL_EX *);
typedef DWORD (WINAPI *nsi_set_all_fn)(DWORD, DWORD, const TEST_NPI_MODULEID *, DWORD,
                                       const void *, DWORD, const void *, DWORD);
typedef DWORD (WINAPI *nsi_set_param_ex_fn)(TEST_NSI_SET_PARAM_EX *);
typedef DWORD (WINAPI *nsi_set_param_fn)(DWORD, DWORD, const TEST_NPI_MODULEID *, DWORD,
                                         const void *, DWORD, DWORD, const void *, DWORD, DWORD);
typedef DWORD (WINAPI *nsi_get_param_fn)(DWORD, const TEST_NPI_MODULEID *, DWORD,
                                         const void *, DWORD, DWORD, void *, DWORD, DWORD);

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var)

static TEST_NPI_MODULEID make_ms_module(DWORD suffix) {
    TEST_NPI_MODULEID id;
    memset(&id, 0, sizeof(id));
    id.Length = (WORD)sizeof(id);
    id.Type = 1;
    id.Guid.Data1 = 0xEB004A00u + suffix;
    id.Guid.Data2 = 0x9B1Au;
    id.Guid.Data3 = 0x11D4u;
    id.Guid.Data4[0] = 0x91;
    id.Guid.Data4[1] = 0x23;
    id.Guid.Data4[2] = 0x00;
    id.Guid.Data4[3] = 0x50;
    id.Guid.Data4[4] = 0x04;
    id.Guid.Data4[5] = 0x77;
    id.Guid.Data4[6] = 0x59;
    id.Guid.Data4[7] = 0xBC;
    return id;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE ip = LoadLibraryW(L"iphlpapi.dll");
    HMODULE nsi = LoadLibraryW(L"nsi.dll");
    CHECK(ip && nsi);

    /* Existing helpers used to query live guest interface metadata */
    GET(ip, get_if_table_fn, pGetIfTable, GetIfTable);
    GET(ip, idx_to_luid_fn, pIndexToLuid, ConvertInterfaceIndexToLuid);
    GET(ip, luid_to_guid_fn, pLuidToGuid, ConvertInterfaceLuidToGuid);
    GET(ip, luid_to_alias_fn, pLuidToAlias, ConvertInterfaceLuidToAlias);
    GET(ip, guid_to_str_a_fn, pGuidToStrA, ConvertGuidToStringA);
    GET(ip, get_ip_stats_fn, pGetIpStatistics, GetIpStatistics);
    GET(nsi, nsi_get_param_fn, pNsiGetParameter, NsiGetParameter);

    /* All 12 new iphlpapi.dll providers */
    GET(ip, nh_name_from_guid_fn, pNhNameFromGuid, NhGetInterfaceNameFromGuid);
    GET(ip, nh_guid_from_name_fn, pNhGuidFromName, NhGetGuidFromInterfaceName);
    GET(ip, set_adapter_ip_fn, pSetAdapterIp, SetAdapterIpAddress);
    GET(ip, row_fn, pIntCreateFwd, InternalCreateIpForwardEntry);
    GET(ip, row_fn, pIntSetFwd, InternalSetIpForwardEntry);
    GET(ip, row_fn, pIntDelFwd, InternalDeleteIpForwardEntry);
    GET(ip, row_fn, pIntCreateNet, InternalCreateIpNetEntry);
    GET(ip, row_fn, pIntSetNet, InternalSetIpNetEntry);
    GET(ip, row_fn, pIntDelNet, InternalDeleteIpNetEntry);
    GET(ip, row_fn, pIntSetIf, InternalSetIfEntry);
    GET(ip, row_fn, pIntSetStats, InternalSetIpStats);
    GET(ip, row_fn, pIntSetTcp, InternalSetTcpEntry);

    /* All 4 new nsi.dll providers */
    GET(nsi, nsi_set_all_fn, pNsiSetAll, NsiSetAllParameters);
    GET(nsi, nsi_set_all_ex_fn, pNsiSetAllEx, NsiSetAllParametersEx);
    GET(nsi, nsi_set_param_fn, pNsiSetParam, NsiSetParameter);
    GET(nsi, nsi_set_param_ex_fn, pNsiSetParamEx, NsiSetParameterEx);

    /* Locate loopback interface via GetIfTable */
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

    ULONGLONG lo_luid = 0;
    GUID lo_guid;
    WCHAR lo_alias[257];
    memset(&lo_guid, 0, sizeof(lo_guid));
    memset(lo_alias, 0, sizeof(lo_alias));
    CHECK(pIndexToLuid(lo_index, &lo_luid) == NO_ERROR && lo_luid != 0);
    CHECK(pLuidToGuid(&lo_luid, &lo_guid) == NO_ERROR);
    CHECK(pLuidToAlias(&lo_luid, lo_alias, 257) == NO_ERROR && lo_alias[0] != 0);

    char lo_guid_str[64];
    memset(lo_guid_str, 0, sizeof(lo_guid_str));
    CHECK(pGuidToStrA(&lo_guid, lo_guid_str, sizeof(lo_guid_str)) == NO_ERROR);
    CHECK(lo_guid_str[0] == '{' && strlen(lo_guid_str) == 38);

    /* 1. NhGetInterfaceNameFromGuid & NhGetGuidFromInterfaceName */
    BYTE guid_raw[sizeof(GUID) + 2];
    memset(guid_raw, 0x5a, sizeof(guid_raw));
    memcpy(guid_raw + 1, &lo_guid, sizeof(GUID));

    BYTE len_raw[6];
    memset(len_raw, 0xa5, sizeof(len_raw));
    ULONG zero_len = 0;
    memcpy(len_raw + 1, &zero_len, sizeof(ULONG));

    CHECK(pNhNameFromGuid(NULL, NULL, (PULONG)(len_raw + 1), 0, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pNhNameFromGuid((const GUID *)(guid_raw + 1), NULL, NULL, 0, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pNhNameFromGuid((const GUID *)(guid_raw + 1), NULL, (PULONG)(len_raw + 1), 0, 0) ==
          ERROR_INSUFFICIENT_BUFFER);
    CHECK(len_raw[0] == 0xa5 && len_raw[5] == 0xa5);

    ULONG needed = 0;
    memcpy(&needed, len_raw + 1, sizeof(ULONG));
    CHECK(needed == (ULONG)((wcslen(lo_alias) + 1) * sizeof(WCHAR)));

    BYTE name_raw[520];
    memset(name_raw, 0x5a, sizeof(name_raw));
    ULONG short_len = needed - 2;
    memcpy(len_raw + 1, &short_len, sizeof(ULONG));
    CHECK(pNhNameFromGuid((const GUID *)(guid_raw + 1), (LPWSTR)(name_raw + 1),
                          (PULONG)(len_raw + 1), 0, 0) == ERROR_INSUFFICIENT_BUFFER);
    for (size_t i = 0; i < sizeof(name_raw); ++i) CHECK(name_raw[i] == 0x5a);

    CHECK(pNhNameFromGuid((const GUID *)(guid_raw + 1), (LPWSTR)(name_raw + 1),
                          (PULONG)(len_raw + 1), 0, 0) == NO_ERROR);
    CHECK(name_raw[0] == 0x5a && name_raw[needed + 1] == 0x5a);
    WCHAR aligned_name[257];
    memset(aligned_name, 0, sizeof(aligned_name));
    memcpy(aligned_name, name_raw + 1, needed);
    CHECK(wcscmp(aligned_name, lo_alias) == 0);

    /* Unknown GUID sets ERROR_PATH_NOT_FOUND and returns ERROR_NOT_FOUND */
    GUID zero_guid;
    memset(&zero_guid, 0, sizeof(zero_guid));
    SetLastError(0);
    CHECK(pNhNameFromGuid(&zero_guid, (LPWSTR)(name_raw + 1), (PULONG)(len_raw + 1), 0, 0) ==
          ERROR_NOT_FOUND);
    CHECK(GetLastError() == ERROR_PATH_NOT_FOUND);

    /* Round-trip NhGetGuidFromInterfaceName (exact + case-insensitive) */
    BYTE back_raw[sizeof(GUID) + 2];
    memset(back_raw, 0x33, sizeof(back_raw));
    CHECK(pNhGuidFromName(NULL, (GUID *)(back_raw + 1), 0, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pNhGuidFromName(L"", (GUID *)(back_raw + 1), 0, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pNhGuidFromName(aligned_name, NULL, 0, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pNhGuidFromName(L"no_such_iface_999", (GUID *)(back_raw + 1), 0, 0) ==
          ERROR_FILE_NOT_FOUND);
    CHECK(pNhGuidFromName((LPCWSTR)(name_raw + 1), (GUID *)(back_raw + 1), 0, 0) == NO_ERROR);
    CHECK(back_raw[0] == 0x33 && back_raw[sizeof(GUID) + 1] == 0x33);
    CHECK(memcmp(back_raw + 1, &lo_guid, sizeof(GUID)) == 0);

    WCHAR upper_name[257];
    for (size_t i = 0; aligned_name[i]; ++i) {
        WCHAR c = aligned_name[i];
        upper_name[i] = (c >= L'a' && c <= L'z') ? (WCHAR)(c - L'a' + L'A') : c;
        upper_name[i + 1] = 0;
    }
    memset(back_raw, 0x44, sizeof(back_raw));
    CHECK(pNhGuidFromName(upper_name, (GUID *)(back_raw + 1), 0, 0) == NO_ERROR);
    CHECK(memcmp(back_raw + 1, &lo_guid, sizeof(GUID)) == 0);

    /* 2. SetAdapterIpAddress */
    CHECK(pSetAdapterIp(NULL, 0, 0, 0, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pSetAdapterIp("not-a-guid", 0, 0, 0, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pSetAdapterIp("{00000000-0000-0000-0000-000000000000}", 1, 0, 0, 0) ==
          ERROR_DEV_NOT_EXIST);
    /* Discontiguous mask & non-loopback IP on loopback adapter rejected before ACL */
    CHECK(pSetAdapterIp(lo_guid_str, 0, 0x0200007fu, 0xff00ff00u, 0) == ERROR_INVALID_PARAMETER);
    char bare_guid[37];
    memcpy(bare_guid, lo_guid_str + 1, 36);
    bare_guid[36] = 0;
    CHECK(pSetAdapterIp(bare_guid, 0, 0x0a0200c0u, 0x00ffffffu, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pSetAdapterIp(lo_guid_str, 0, 0x0200007fu, 0x000000ffu, 0x010000e0u) ==
          ERROR_INVALID_PARAMETER);
    DWORD sa_rc = pSetAdapterIp(lo_guid_str, 0, 0x0200007fu, 0x000000ffu, 0);
    CHECK(sa_rc == ERROR_ACCESS_DENIED || sa_rc == NO_ERROR);
    DWORD dhcp_rc = pSetAdapterIp(lo_guid_str, 1, 0, 0, 0);
    CHECK(dhcp_rc == sa_rc);

    /* 3. Internal{Create,Set,Delete}IpForwardEntry */
    BYTE fwd_raw[sizeof(MIB_IPFORWARDROW) + 2];
    memset(fwd_raw, 0x5a, sizeof(fwd_raw));
    MIB_IPFORWARDROW bad_fwd;
    memset(&bad_fwd, 0, sizeof(bad_fwd));
    bad_fwd.dwForwardDest = 1;
    bad_fwd.dwForwardMask = 0xff00ff00u;
    bad_fwd.dwForwardIfIndex = lo_index;
    memcpy(fwd_raw + 1, &bad_fwd, sizeof(bad_fwd));
    CHECK(pIntCreateFwd(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pIntSetFwd(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pIntDelFwd(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pIntCreateFwd(fwd_raw + 1) == ERROR_INVALID_PARAMETER);
    CHECK(pIntSetFwd(fwd_raw + 1) == ERROR_INVALID_PARAMETER);
    CHECK(pIntDelFwd(fwd_raw + 1) == ERROR_INVALID_PARAMETER);
    CHECK(fwd_raw[0] == 0x5a && fwd_raw[sizeof(MIB_IPFORWARDROW) + 1] == 0x5a);

    MIB_IPFORWARDROW good_fwd;
    memset(&good_fwd, 0, sizeof(good_fwd));
    good_fwd.dwForwardDest = 0x006433c6u; /* 198.51.100.0 */
    good_fwd.dwForwardMask = 0x00ffffffu; /* 255.255.255.0 */
    good_fwd.dwForwardNextHop = 0;
    good_fwd.dwForwardIfIndex = lo_index;
    good_fwd.dwForwardType = MIB_IPROUTE_TYPE_DIRECT;
    good_fwd.dwForwardProto = MIB_IPPROTO_NETMGMT;
    good_fwd.dwForwardMetric1 = 200;
    memcpy(fwd_raw + 1, &good_fwd, sizeof(good_fwd));
    DWORD fwd_rc = pIntCreateFwd(fwd_raw + 1);
    CHECK(fwd_rc == ERROR_ACCESS_DENIED || fwd_rc == NO_ERROR);
    if (fwd_rc == NO_ERROR) {
        good_fwd.dwForwardMetric1 = 250;
        memcpy(fwd_raw + 1, &good_fwd, sizeof(good_fwd));
        CHECK(pIntSetFwd(fwd_raw + 1) == NO_ERROR);
        CHECK(pIntDelFwd(fwd_raw + 1) == NO_ERROR);
        CHECK(pIntDelFwd(fwd_raw + 1) == ERROR_NOT_FOUND);
    } else {
        CHECK(pIntSetFwd(fwd_raw + 1) == ERROR_ACCESS_DENIED);
        CHECK(pIntDelFwd(fwd_raw + 1) == ERROR_ACCESS_DENIED);
    }

    /* 4. Internal{Create,Set,Delete}IpNetEntry */
    BYTE net_raw[sizeof(MIB_IPNETROW) + 2];
    memset(net_raw, 0x5a, sizeof(net_raw));
    MIB_IPNETROW bad_net;
    memset(&bad_net, 0, sizeof(bad_net));
    memcpy(net_raw + 1, &bad_net, sizeof(bad_net));
    CHECK(pIntCreateNet(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pIntSetNet(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pIntDelNet(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pIntCreateNet(net_raw + 1) == ERROR_INVALID_PARAMETER);
    CHECK(pIntSetNet(net_raw + 1) == ERROR_INVALID_PARAMETER);
    CHECK(pIntDelNet(net_raw + 1) == ERROR_INVALID_PARAMETER);
    CHECK(net_raw[0] == 0x5a && net_raw[sizeof(MIB_IPNETROW) + 1] == 0x5a);

    MIB_IPNETROW good_net;
    memset(&good_net, 0, sizeof(good_net));
    good_net.dwIndex = lo_index;
    good_net.dwPhysAddrLen = 6;
    good_net.bPhysAddr[0] = 0x02;
    good_net.bPhysAddr[1] = 0x11;
    good_net.bPhysAddr[2] = 0x22;
    good_net.bPhysAddr[3] = 0x33;
    good_net.bPhysAddr[4] = 0x44;
    good_net.bPhysAddr[5] = 0x55;
    good_net.dwAddr = 0x096433c6u; /* 198.51.100.9 */
    good_net.dwType = 4;           /* MIB_IPNET_TYPE_STATIC */
    memcpy(net_raw + 1, &good_net, sizeof(good_net));
    DWORD net_rc = pIntCreateNet(net_raw + 1);
    CHECK(net_rc == ERROR_ACCESS_DENIED || net_rc == NO_ERROR);
    if (net_rc == NO_ERROR) {
        good_net.bPhysAddr[5] = 0x66;
        memcpy(net_raw + 1, &good_net, sizeof(good_net));
        CHECK(pIntSetNet(net_raw + 1) == NO_ERROR);
        CHECK(pIntDelNet(net_raw + 1) == NO_ERROR);
        CHECK(pIntDelNet(net_raw + 1) == ERROR_NOT_FOUND);
    } else {
        CHECK(pIntSetNet(net_raw + 1) == ERROR_ACCESS_DENIED);
        CHECK(pIntDelNet(net_raw + 1) == ERROR_ACCESS_DENIED);
    }

    /* 5. InternalSetIfEntry */
    CHECK(pIntSetIf(NULL) == ERROR_INVALID_PARAMETER);
    BYTE if_raw[sizeof(MIB_IFROW) + 2];
    memset(if_raw, 0x5a, sizeof(if_raw));
    MIB_IFROW if_row;
    memset(&if_row, 0, sizeof(if_row));
    if_row.dwIndex = lo_index;
    if_row.dwAdminStatus = 9;
    memcpy(if_raw + 1, &if_row, sizeof(if_row));
    CHECK(pIntSetIf(if_raw + 1) == ERROR_INVALID_PARAMETER);
    if_row.dwAdminStatus = 2;
    memcpy(if_raw + 1, &if_row, sizeof(if_row));
    CHECK(pIntSetIf(if_raw + 1) == ERROR_NOT_SUPPORTED);
    if_row.dwIndex = 0x00ffffffu;
    memcpy(if_raw + 1, &if_row, sizeof(if_row));
    CHECK(pIntSetIf(if_raw + 1) == ERROR_FILE_NOT_FOUND);
    CHECK(if_raw[0] == 0x5a && if_raw[sizeof(MIB_IFROW) + 1] == 0x5a);

    /* 6. InternalSetIpStats */
    CHECK(pIntSetStats(NULL) == ERROR_INVALID_PARAMETER);
    MIB_IPSTATS saved_stats;
    memset(&saved_stats, 0, sizeof(saved_stats));
    CHECK(pGetIpStatistics(&saved_stats) == NO_ERROR);
    BYTE stats_raw[10];
    memset(stats_raw, 0x5a, sizeof(stats_raw));
    DWORD bad_stats[2] = { 0, 64 };
    memcpy(stats_raw + 1, bad_stats, sizeof(bad_stats));
    CHECK(pIntSetStats(stats_raw + 1) == ERROR_INVALID_PARAMETER);
    DWORD good_stats[2] = { 2, 64 };
    memcpy(stats_raw + 1, good_stats, sizeof(good_stats));
    DWORD st_rc = pIntSetStats(stats_raw + 1);
    CHECK(st_rc == ERROR_ACCESS_DENIED || st_rc == NO_ERROR);
    if (st_rc == NO_ERROR && saved_stats.dwDefaultTTL >= 1 && saved_stats.dwDefaultTTL <= 255) {
        DWORD restore_stats[2] = { 2, saved_stats.dwDefaultTTL };
        CHECK(pIntSetStats(restore_stats) == NO_ERROR);
    }
    CHECK(stats_raw[0] == 0x5a && stats_raw[9] == 0x5a);

    /* 7. InternalSetTcpEntry */
    CHECK(pIntSetTcp(NULL) == ERROR_INVALID_PARAMETER);
    BYTE tcp_raw[sizeof(MIB_TCPROW) + 2];
    memset(tcp_raw, 0x5a, sizeof(tcp_raw));
    MIB_TCPROW tcp_row;
    memset(&tcp_row, 0, sizeof(tcp_row));
    tcp_row.dwState = 5; /* ESTAB -> invalid for SetTcpEntry */
    memcpy(tcp_raw + 1, &tcp_row, sizeof(tcp_row));
    CHECK(pIntSetTcp(tcp_raw + 1) == ERROR_INVALID_PARAMETER);
    tcp_row.dwState = MIB_TCP_STATE_DELETE_TCB;
    tcp_row.dwLocalAddr = 0x0100007fu;
    tcp_row.dwLocalPort = 0x0100u;
    tcp_row.dwRemoteAddr = 0x0100007fu;
    tcp_row.dwRemotePort = 0x0200u;
    memcpy(tcp_raw + 1, &tcp_row, sizeof(tcp_row));
    DWORD tcp_rc = pIntSetTcp(tcp_raw + 1);
    CHECK(tcp_rc == ERROR_ACCESS_DENIED || tcp_rc == ERROR_NOT_FOUND);
    CHECK(tcp_raw[0] == 0x5a && tcp_raw[sizeof(MIB_TCPROW) + 1] == 0x5a);

    /* 8. NsiSetAllParameters, NsiSetAllParametersEx, NsiSetParameter, NsiSetParameterEx */
    TEST_NPI_MODULEID mod_ipv4 = make_ms_module(0x00);
    TEST_NPI_MODULEID mod_tcp  = make_ms_module(0x03);
    TEST_NPI_MODULEID mod_ndis = make_ms_module(0x11);
    TEST_NPI_MODULEID mod_bad  = make_ms_module(0x77);

    CHECK(pNsiSetAllEx(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pNsiSetParamEx(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pNsiSetAll(99, 0, &mod_ipv4, 2, NULL, 0, NULL, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pNsiSetAll(0, 0, &mod_ipv4, 2, NULL, 0, NULL, 0) == ERROR_NOT_SUPPORTED);
    CHECK(pNsiSetAll(2, 0, &mod_ipv4, 2, NULL, 0, NULL, 0) == ERROR_NOT_SUPPORTED);
    CHECK(pNsiSetAll(1, 99, &mod_ipv4, 2, NULL, 0, NULL, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pNsiSetAll(1, 0, &mod_bad, 2, NULL, 0, NULL, 0) == ERROR_NOT_SUPPORTED);

    /* NsiSetParameter: 10 arguments exercise Win64 stack slots 9 (DataSize) and 10 (DataOffset) */
    DWORD cmpt_id = 1;
    DWORD cur_ttl = 0;
    CHECK(pNsiGetParameter(1, &mod_ipv4, 2, &cmpt_id, 4, 0, &cur_ttl, 4, 8) == NO_ERROR);
    CHECK(cur_ttl >= 1 && cur_ttl <= 255);

    DWORD bad_ttl = 0;
    DWORD good_ttl = 64;
    /* Dynamic param_type rejected */
    CHECK(pNsiSetParam(1, 0, &mod_ipv4, 2, &cmpt_id, 4, 1, &good_ttl, 4, 8) ==
          ERROR_INVALID_PARAMETER);
    /* Out-of-bounds DataOffset (slot 10 = 16) rejected -> proves slot 10 is intact */
    CHECK(pNsiSetParam(1, 0, &mod_ipv4, 2, &cmpt_id, 4, 0, &good_ttl, 4, 16) ==
          ERROR_INVALID_PARAMETER);
    /* Invalid TTL value (0) at offset 8 rejected */
    CHECK(pNsiSetParam(1, 0, &mod_ipv4, 2, &cmpt_id, 4, 0, &bad_ttl, 4, 8) ==
          ERROR_INVALID_PARAMETER);
    /* Valid TTL at offset 8 reaches ACL (or succeeds if elevated) */
    DWORD nsi_p_rc = pNsiSetParam(1, 0, &mod_ipv4, 2, &cmpt_id, 4, 0, &good_ttl, 4, 8);
    CHECK(nsi_p_rc == ERROR_ACCESS_DENIED || nsi_p_rc == NO_ERROR);
    if (nsi_p_rc == NO_ERROR) {
        DWORD readback = 0;
        CHECK(pNsiGetParameter(1, &mod_ipv4, 2, &cmpt_id, 4, 0, &readback, 4, 8) == NO_ERROR);
        CHECK(readback == good_ttl);
        CHECK(pNsiSetParam(1, 0, &mod_ipv4, 2, &cmpt_id, 4, 0, &cur_ttl, 4, 8) == NO_ERROR);
    }

    /* NsiSetParameterEx: unaligned struct with NDIS loopback admin_status checks */
    BYTE set_param_raw[sizeof(TEST_NSI_SET_PARAM_EX) + 2];
    memset(set_param_raw, 0x5a, sizeof(set_param_raw));
    DWORD admin_down = 2;
    DWORD admin_bad = 9;
    TEST_NSI_SET_PARAM_EX sp;
    memset(&sp, 0, sizeof(sp));
    sp.Module = &mod_ndis;
    sp.Table = 0; /* NSI_NDIS_IFINFO_TABLE */
    sp.Store = 1;
    sp.Action = 0;
    sp.Key = &lo_luid;
    sp.KeySize = sizeof(lo_luid);
    sp.ParamType = 0;
    sp.Data = &admin_bad;
    sp.DataSize = 4;
    sp.DataOffset = 16; /* offsetof(NsiNdisIfinfoRw, admin_status) */
    memcpy(set_param_raw + 1, &sp, sizeof(sp));
    CHECK(pNsiSetParamEx((TEST_NSI_SET_PARAM_EX *)(set_param_raw + 1)) == ERROR_INVALID_PARAMETER);

    sp.Data = &admin_down;
    memcpy(set_param_raw + 1, &sp, sizeof(sp));
    CHECK(pNsiSetParamEx((TEST_NSI_SET_PARAM_EX *)(set_param_raw + 1)) == ERROR_NOT_SUPPORTED);
    CHECK(set_param_raw[0] == 0x5a && set_param_raw[sizeof(TEST_NSI_SET_PARAM_EX) + 1] == 0x5a);

    /* NsiSetAllParameters & unaligned NsiSetAllParametersEx */
    TEST_NSI_IP_CMPT_RW cmpt_rw;
    cmpt_rw.NotForwarding = 1;
    cmpt_rw.Unk = 0xFFFFFFFFu;
    cmpt_rw.DefaultTtl = 64;
    cmpt_rw.Unk2 = 0xFFFFFFFFu;
    DWORD nsi_all_rc = pNsiSetAll(1, 0, &mod_ipv4, 2, &cmpt_id, 4, &cmpt_rw, sizeof(cmpt_rw));
    CHECK(nsi_all_rc == ERROR_ACCESS_DENIED || nsi_all_rc == NO_ERROR);
    if (nsi_all_rc == NO_ERROR) {
        cmpt_rw.DefaultTtl = cur_ttl;
        CHECK(pNsiSetAll(1, 0, &mod_ipv4, 2, &cmpt_id, 4, &cmpt_rw, sizeof(cmpt_rw)) == NO_ERROR);
    }

    /* IPv4 forward route via unaligned NsiSetAllParametersEx */
    TEST_NSI_IPV4_FWD_KEY nsi_fkey;
    TEST_NSI_IP_FWD_RW nsi_frw;
    memset(&nsi_fkey, 0, sizeof(nsi_fkey));
    memset(&nsi_frw, 0, sizeof(nsi_frw));
    nsi_fkey.Prefix[0] = 198;
    nsi_fkey.Prefix[1] = 51;
    nsi_fkey.Prefix[2] = 100;
    nsi_fkey.Prefix[3] = 0;
    nsi_fkey.PrefixLen = 33; /* invalid */
    nsi_fkey.Luid = lo_luid;
    nsi_fkey.Luid2 = lo_luid;
    nsi_frw.Metric = 44;
    nsi_frw.Protocol = 3;

    BYTE set_all_raw[sizeof(TEST_NSI_SET_ALL_EX) + 2];
    memset(set_all_raw, 0x5a, sizeof(set_all_raw));
    TEST_NSI_SET_ALL_EX sa;
    memset(&sa, 0, sizeof(sa));
    sa.Module = &mod_ipv4;
    sa.Table = 16; /* NSI_IP_FORWARD_TABLE */
    sa.Store = 1;
    sa.Action = 1; /* NSI_SET_CREATE_ONLY */
    sa.Key = &nsi_fkey;
    sa.KeySize = sizeof(nsi_fkey);
    sa.RwData = &nsi_frw;
    sa.RwSize = sizeof(nsi_frw);
    memcpy(set_all_raw + 1, &sa, sizeof(sa));
    CHECK(pNsiSetAllEx((TEST_NSI_SET_ALL_EX *)(set_all_raw + 1)) == ERROR_INVALID_PARAMETER);

    nsi_fkey.PrefixLen = 24;
    DWORD nf_rc = pNsiSetAllEx((TEST_NSI_SET_ALL_EX *)(set_all_raw + 1));
    CHECK(nf_rc == ERROR_ACCESS_DENIED || nf_rc == NO_ERROR);
    if (nf_rc == NO_ERROR) {
        sa.Action = 3; /* NSI_SET_DELETE */
        sa.RwData = NULL;
        sa.RwSize = 0;
        memcpy(set_all_raw + 1, &sa, sizeof(sa));
        CHECK(pNsiSetAllEx((TEST_NSI_SET_ALL_EX *)(set_all_raw + 1)) == NO_ERROR);
    }
    CHECK(set_all_raw[0] == 0x5a && set_all_raw[sizeof(TEST_NSI_SET_ALL_EX) + 1] == 0x5a);

    /* IPv4 neighbour via NsiSetAllParameters */
    TEST_NSI_IPV4_NEIGH_KEY nsi_nkey;
    TEST_NSI_IP_NEIGH_RW nsi_nrw;
    memset(&nsi_nkey, 0, sizeof(nsi_nkey));
    memset(&nsi_nrw, 0, sizeof(nsi_nrw));
    nsi_nkey.Luid = lo_luid;
    nsi_nkey.Luid2 = lo_luid;
    CHECK(pNsiSetAll(1, 2, &mod_ipv4, 11, &nsi_nkey, sizeof(nsi_nkey),
                     &nsi_nrw, sizeof(nsi_nrw)) == ERROR_INVALID_PARAMETER);
    nsi_nkey.Addr[0] = 198;
    nsi_nkey.Addr[1] = 51;
    nsi_nkey.Addr[2] = 100;
    nsi_nkey.Addr[3] = 88;
    nsi_nrw.PhysAddr[0] = 0x02;
    nsi_nrw.PhysAddr[5] = 0x88;
    DWORD nn_rc = pNsiSetAll(1, 2, &mod_ipv4, 11, &nsi_nkey, sizeof(nsi_nkey),
                             &nsi_nrw, sizeof(nsi_nrw));
    CHECK(nn_rc == ERROR_ACCESS_DENIED || nn_rc == NO_ERROR);
    if (nn_rc == NO_ERROR) {
        CHECK(pNsiSetAll(1, 3, &mod_ipv4, 11, &nsi_nkey, sizeof(nsi_nkey), NULL, 0) == NO_ERROR);
    }

    /* TCP closing via NsiSetAllParameters */
    TEST_NSI_TCP_CONN_KEY tkey;
    memset(&tkey, 0, sizeof(tkey));
    tkey.Local[0] = 99; /* bad AF */
    tkey.Remote[0] = 99;
    CHECK(pNsiSetAll(1, 3, &mod_tcp, 16, &tkey, sizeof(tkey), NULL, 0) == ERROR_INVALID_PARAMETER);
    tkey.Local[0] = 2; /* AF_INET */
    tkey.Remote[0] = 2;
    tkey.Local[4] = 127; tkey.Local[7] = 1;
    tkey.Remote[4] = 127; tkey.Remote[7] = 1;
    DWORD nt_rc = pNsiSetAll(1, 3, &mod_tcp, 16, &tkey, sizeof(tkey), NULL, 0);
    CHECK(nt_rc == ERROR_ACCESS_DENIED || nt_rc == ERROR_NOT_FOUND);

    puts("PASS zero_ipmore");
    return 0;
}
