// Standalone Win64 guest. No socket bind, DNS lookup, connect, send or receive.
#undef _WIN32_WINNT
#include "check.h"
#include <winsock2.h>
#include <ws2tcpip.h>
#include <iphlpapi.h>
#include <icmpapi.h>
#include <stddef.h>
#include <stdlib.h>
#define LOAD(dll, name)                                                                   \
    __typeof__(&name) p##name = (__typeof__(&name))(uintptr_t)GetProcAddress(dll, #name); \
    CHECK(p##name)
#define SZ(type, size) _Static_assert(sizeof(type) == (size), #type " size")
#define OFF(type, field, pos) _Static_assert(offsetof(type, field) == (pos), #type "." #field)
SZ(ICMP_ECHO_REPLY, 40);
OFF(ICMP_ECHO_REPLY, Reserved, 14);
SZ(ICMPV6_ECHO_REPLY, 36);
OFF(ICMPV6_ECHO_REPLY, Status, 28);
SZ(IP_ADDR_STRING, 48);
SZ(FIXED_INFO, 600);
OFF(FIXED_INFO, DnsServerList, 272);
OFF(FIXED_INFO, NodeType, 320);
OFF(FIXED_INFO, EnableRouting, 584);
SZ(IP_PER_ADAPTER_INFO, 64);
OFF(IP_PER_ADAPTER_INFO, DnsServerList, 16);
SZ(SOCKADDR_IN6_PAIR, 16);
SZ(SOCKADDR_IN6, 28);
SZ(MIB_TCPROW, 20);
SZ(MIB_TCP6ROW, 52);
SZ(MIB_TCPROW2, 28);
SZ(MIB_TCP6ROW2, 60);
SZ(MIB_TCPROW_OWNER_PID, 24);
SZ(MIB_TCP6ROW_OWNER_PID, 56);
SZ(MIB_TCPROW_OWNER_MODULE, 160);
SZ(MIB_TCP6ROW_OWNER_MODULE, 192);
OFF(MIB_TCPROW_OWNER_MODULE, dwOwningPid, 20);
OFF(MIB_TCP6ROW_OWNER_MODULE, dwOwningPid, 52);
OFF(MIB_TCPTABLE_OWNER_MODULE, table, 8);
SZ(MIB_UDPROW, 8);
SZ(MIB_UDP6ROW, 24);
SZ(MIB_UDPROW_OWNER_PID, 12);
SZ(MIB_UDP6ROW_OWNER_PID, 28);
SZ(MIB_UDPROW_OWNER_MODULE, 160);
SZ(MIB_UDP6ROW_OWNER_MODULE, 176);
OFF(MIB_UDP6ROW_OWNER_MODULE, liCreateTimestamp, 32);
OFF(MIB_UDPTABLE_OWNER_MODULE, table, 8);

int main(void) {
    HMODULE ip = LoadLibraryA("iphlpapi.dll"), ws = LoadLibraryA("ws2_32.dll");
    CHECK(ip && ws);
    LOAD(ip, IcmpParseReplies);
    LOAD(ip, Icmp6ParseReplies);
    LOAD(ip, GetCurrentThreadCompartmentId);
    LOAD(ip, GetNetworkParams);
    LOAD(ip, GetPerAdapterInfo);
    LOAD(ip, CreateSortedAddressPairs);
    LOAD(ip, FreeMibTable);
    LOAD(ip, GetExtendedTcpTable);
    LOAD(ip, GetExtendedUdpTable);
    LOAD(ip, GetOwnerModuleFromTcpEntry);
    LOAD(ip, GetOwnerModuleFromTcp6Entry);
    LOAD(ws, WSAStartup);
    LOAD(ws, socket);
    LOAD(ws, closesocket);
    LOAD(ws, WSACleanup);
    CHECK(pGetCurrentThreadCompartmentId() == 1);
    ICMP_ECHO_REPLY reply = {0};
    reply.Status = 12345;
    reply.Reserved = 3;
    SetLastError(777);
    CHECK(pIcmpParseReplies(&reply, sizeof(reply)) == 3 && !reply.Reserved && GetLastError() == 777);
    CHECK(!pIcmpParseReplies(&reply, sizeof(reply)) && GetLastError() == 12345);
    ICMPV6_ECHO_REPLY reply6 = {0};
    CHECK(pIcmp6ParseReplies(&reply6, sizeof(reply6)) == 1);
    reply6.Status = IP_REQ_TIMED_OUT;
    CHECK(!pIcmp6ParseReplies(&reply6, sizeof(reply6)) && GetLastError() == IP_REQ_TIMED_OUT);
    ULONG count = 0;
    CHECK(pGetNetworkParams(NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pGetNetworkParams(NULL, &count) == ERROR_BUFFER_OVERFLOW && count >= sizeof(FIXED_INFO));
    FIXED_INFO *params = malloc(count);
    CHECK(params && pGetNetworkParams(params, &count) == 0);
    CHECK(params->CurrentDnsServer == &params->DnsServerList && params->NodeType == HYBRID_NODETYPE);
    free(params);
    CHECK(pGetPerAdapterInfo(0xffffffffu, NULL, &count) == ERROR_NO_DATA);
    SOCKADDR_IN6 dst = {0};
    dst.sin6_family = AF_INET6;
    const BYTE mapped_loopback[16] = {0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 255, 127, 0, 0, 1};
    memcpy(&dst.sin6_addr, mapped_loopback, sizeof(mapped_loopback));
    dst.sin6_port = 0x5000;
    SOCKADDR_IN6_PAIR *pairs = NULL;
    CHECK(pCreateSortedAddressPairs(NULL, 0, &dst, 501, 0, &pairs, &count) == ERROR_INVALID_PARAMETER);
    CHECK(pCreateSortedAddressPairs(NULL, 0, &dst, 1, 0, &pairs, &count) == 0);
    CHECK(count == 1 && pairs && pairs[0].SourceAddress && pairs[0].DestinationAddress);
    CHECK(!memcmp(&pairs[0].SourceAddress->sin6_addr, mapped_loopback, sizeof(mapped_loopback)));
    CHECK(!memcmp(pairs[0].DestinationAddress, &dst, sizeof(dst)));
    pFreeMibTable(pairs);
    WSADATA startup;
    CHECK(!pWSAStartup(MAKEWORD(2, 2), &startup));
    SOCKET tcp = psocket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    SOCKET udp = psocket(AF_INET6, SOCK_DGRAM, IPPROTO_UDP);
    CHECK(tcp != INVALID_SOCKET && udp != INVALID_SOCKET);
    CHECK(pGetExtendedTcpTable(NULL, NULL, TRUE, AF_INET, TCP_TABLE_BASIC_ALL, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pGetExtendedTcpTable(NULL, &count, TRUE, AF_INET, TCP_TABLE_OWNER_MODULE_ALL, 0) ==
          ERROR_INSUFFICIENT_BUFFER);
    MIB_TCPTABLE_OWNER_MODULE *rows = malloc(count);
    CHECK(rows && !pGetExtendedTcpTable(rows, &count, TRUE, AF_INET, TCP_TABLE_OWNER_MODULE_ALL, 0));
    CHECK(rows->dwNumEntries && rows->table[0].dwOwningPid == GetCurrentProcessId());
    DWORD needed = 0;
    CHECK(pGetOwnerModuleFromTcpEntry(&rows->table[0], TCPIP_OWNER_MODULE_INFO_BASIC, NULL, &needed) ==
          ERROR_INSUFFICIENT_BUFFER);
    TCPIP_OWNER_MODULE_BASIC_INFO *info = malloc(needed);
    CHECK(info &&
          !pGetOwnerModuleFromTcpEntry(&rows->table[0], TCPIP_OWNER_MODULE_INFO_BASIC, info, &needed));
    CHECK(info->pModuleName == (WCHAR *)(info + 1) && *info->pModuleName && *info->pModulePath);
    MIB_TCP6ROW_OWNER_MODULE owner6 = {0};
    CHECK(pGetOwnerModuleFromTcp6Entry(&owner6, TCPIP_OWNER_MODULE_INFO_BASIC, info, &needed) ==
          ERROR_NOT_FOUND);
    owner6.dwOwningPid = GetCurrentProcessId();
    CHECK(!pGetOwnerModuleFromTcp6Entry(&owner6, TCPIP_OWNER_MODULE_INFO_BASIC, info, &needed));
    free(info);
    free(rows);
    CHECK(pGetExtendedUdpTable(NULL, &count, FALSE, AF_INET6, UDP_TABLE_OWNER_PID, 0) ==
          ERROR_INSUFFICIENT_BUFFER);
    MIB_UDP6TABLE_OWNER_PID *urows = malloc(count);
    CHECK(urows && !pGetExtendedUdpTable(urows, &count, FALSE, AF_INET6, UDP_TABLE_OWNER_PID, 0));
    CHECK(urows->dwNumEntries && urows->table[0].dwOwningPid == GetCurrentProcessId());
    free(urows);
    CHECK(!pclosesocket(tcp) && !pclosesocket(udp) && !pWSACleanup());
    puts("PASS iphlpapi_offline");
    return 0;
}
