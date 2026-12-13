// Win64 address parsing and interface identity. No network I/O or name resolution.
#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windns.h>
#include <iphlpapi.h>
#include <stdlib.h>

#define LOAD(name)                                                                       \
    __typeof__(&name) p##name = (__typeof__(&name))(uintptr_t)GetProcAddress(ip, #name); \
    CHECK(p##name)

_Static_assert(sizeof(NET_ADDRESS_INFO) == 528, "NET_ADDRESS_INFO");
_Static_assert(sizeof(MIB_IF_ROW2) == 1352, "MIB_IF_ROW2");

int main(void) {
    HMODULE ip = LoadLibraryA("iphlpapi.dll");
    CHECK(ip);
    LOAD(ParseNetworkString);
    LOAD(GetBestInterface);
    LOAD(GetBestInterfaceEx);
    LOAD(ConvertInterfaceIndexToLuid);
    LOAD(ConvertInterfaceGuidToLuid);
    LOAD(ConvertInterfaceLuidToGuid);
    LOAD(ConvertInterfaceAliasToLuid);
    LOAD(GetIfEntry2);
    LOAD(if_indextoname);
    LOAD(if_nametoindex);
    LOAD(GetAdaptersAddresses);

    NET_ADDRESS_INFO addr;
    USHORT port = 123;
    BYTE bits = 42;
    CHECK(pParseNetworkString(L"[fe80::4%7]:80", NET_STRING_IPV6_SERVICE_NO_SCOPE, &addr, &port, &bits) ==
          ERROR_INVALID_PARAMETER);
    CHECK(addr.Format == NET_ADDRESS_FORMAT_UNSPECIFIED && port == 123 && bits == 42);
    CHECK(!pParseNetworkString(L"2001:db8:0:0:0:0:0:1:8080", NET_STRING_IPV6_SERVICE_NO_SCOPE, &addr, &port,
                               &bits));
    CHECK(addr.Format == NET_ADDRESS_IPV6 && port == 8080 && bits == 255);
    CHECK(addr.Ipv6Address.sin6_port == 0x901f && !addr.Ipv6Address.sin6_scope_id);
    CHECK(addr.Ipv6Address.sin6_addr.s6_addr[15] == 1);

    DWORD index = 0, other = 0;
    CHECK(!pParseNetworkString(L"127.0.0.1", NET_STRING_IPV4_ADDRESS, &addr, &port, &bits));
    CHECK(!pGetBestInterface(addr.Ipv4Address.sin_addr.s_addr, &index) && index);
    CHECK(!pParseNetworkString(L"::1", NET_STRING_IPV6_ADDRESS, &addr, &port, &bits));
    CHECK(!pGetBestInterfaceEx(&addr.IpAddress, &other) && other == index);
    addr.Ipv6Address.sin6_scope_id = 0xffffffff;
    CHECK(pGetBestInterfaceEx(&addr.IpAddress, &other) == ERROR_INVALID_PARAMETER && other == index);

    MIB_IF_ROW2 row = {0};
    NET_LUID id, back;
    GUID guid;
    CHECK(!pConvertInterfaceIndexToLuid(index, &id));
    row.InterfaceLuid = id;
    CHECK(!pGetIfEntry2(&row) && row.InterfaceIndex == index && row.Type == IF_TYPE_SOFTWARE_LOOPBACK);
    CHECK(!pConvertInterfaceLuidToGuid(&id, &guid) && !memcmp(&guid, &row.InterfaceGuid, sizeof(guid)));
    CHECK(!pConvertInterfaceGuidToLuid(&guid, &back) && back.Value == id.Value);
    CHECK(!pConvertInterfaceAliasToLuid(row.Alias, &back) && back.Value == id.Value);
    char name[IF_MAX_STRING_SIZE + 1] = {0};
    CHECK(pif_indextoname(index, name) == name && pif_nametoindex(name) == index);
    for (unsigned i = 0; i <= IF_MAX_STRING_SIZE; ++i)
        name[i] = (char)row.Alias[i];
    CHECK(pif_nametoindex(name) == index);

    ULONG size = 0;
    ULONG flags = GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    CHECK(pGetAdaptersAddresses(AF_INET, flags, NULL, NULL, &size) == ERROR_BUFFER_OVERFLOW);
    CHECK(size >= sizeof(IP_ADAPTER_ADDRESSES) && size < 0x7fffffff);
    size += 4096;
    IP_ADAPTER_ADDRESSES *head = malloc(size);
    CHECK(head && !pGetAdaptersAddresses(AF_INET, flags, NULL, head, &size));
    IP_ADAPTER_ADDRESSES *match = head;
    while (match && match->IfIndex != index)
        match = match->Next;
    CHECK(match && match->Luid.Value == id.Value && match->AdapterName);
    CHECK(match->AdapterName[0] == '{' && match->AdapterName[37] == '}' && !match->AdapterName[38]);
    CHECK(pif_nametoindex(match->AdapterName) == index);
    CHECK(!memcmp(&match->NetworkGuid, &row.NetworkGuid, sizeof(GUID)));
    free(head);
    puts("PASS iphlpapi_identity");
    return 0;
}
